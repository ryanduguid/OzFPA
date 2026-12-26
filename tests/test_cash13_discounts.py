# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

from __future__ import annotations

from datetime import date, timedelta

import numpy as np
import pandas as pd
import pytest

from pyfpa.cash13.discounts import (
    _liquidity_tables,
    _range_safe,
    evaluate_early_pay_discounts,
    implied_annual_rate,
)
from pyfpa.cash13.forecast import cash13_forecast
from pyfpa.cash13.schemas import Cash13Config, WeeklyFlow


def _cfg(**overrides: object) -> Cash13Config:
    params: dict[str, object] = {
        "opening_cash": 25_000.0,
        "weeks": 6,
        "window_start": date(2026, 7, 6),
    }
    params.update(overrides)
    return Cash13Config(**params)  # type: ignore[arg-type]


def test_implied_annual_rate_2_10_net_30() -> None:
    apr = implied_annual_rate(0.02, 10, 30)
    assert apr == pytest.approx(0.02 / 0.98 * 365.0 / 20.0, rel=1e-12)
    assert round(apr, 4) == 0.3724


def test_implied_annual_rate_validation() -> None:
    with pytest.raises(ValueError, match="must be a number"):
        implied_annual_rate(True, 10, 30)
    with pytest.raises(ValueError, match="strictly between 0 and 1"):
        implied_annual_rate(0.0, 10, 30)
    with pytest.raises(ValueError, match="discount_days"):
        implied_annual_rate(0.02, -1, 30)
    with pytest.raises(ValueError, match="net_days"):
        implied_annual_rate(0.02, 10, 10)


def test_evaluate_early_pay_discounts_ranks_and_checks_liquidity() -> None:
    # Bill B-1: $10,000, 2/10 net 30, issued 2026-07-06 -> disc due 2026-07-16 (wk 2), net due 2026-08-05 (wk 5)
    # Bill B-2: $30,000, 2/10 net 30 -> high saving but exceeds $25k opening cash -> liquidity_safe=False!
    # Bill B-3: $10,000, 0.5/10 net 40 -> implied APR 6.11% < 8% borrowing rate -> not recommended
    # Bill B-4: issued 2026-06-01 -> disc due 2026-06-11 (week < 1) -> liquidity_safe=False
    bills = pd.DataFrame([
        {"bill": "B-1", "payee": "Acme Supply", "amount": 10_000.0, "issued_on": "2026-07-06", "discount_rate": 0.02, "discount_days": 10, "net_days": 30},
        {"bill": "B-2", "payee": "Big Steel", "amount": 30_000.0, "issued_on": "2026-07-06", "discount_rate": 0.02, "discount_days": 10, "net_days": 30},
        {"bill": "B-3", "payee": "Slow Terms", "amount": 10_000.0, "issued_on": "2026-07-06", "discount_rate": 0.005, "discount_days": 10, "net_days": 40},
        {"bill": "B-4", "payee": "Expired Disc", "amount": 5_000.0, "issued_on": "2026-06-01", "discount_rate": 0.02, "discount_days": 10, "net_days": 30},
    ])
    cfg = _cfg(
        disbursements=[WeeklyFlow(name="B-1 net", amount=10_000.0, start_week=5)],
    )
    out = evaluate_early_pay_discounts(cfg, bills, annual_borrowing_rate=0.08)
    assert list(out["bill"]) == ["B-2", "B-1", "B-4", "B-3"]
    b1 = out.set_index("bill").loc["B-1"]
    assert b1["discount_amount"] == 200.0
    assert b1["net_payment"] == 9_800.0
    assert b1["financing_cost"] == round(9_800.0 * 0.08 * 20 / 365.0, 2)
    assert b1["net_saving"] == round(200.0 - float(b1["financing_cost"]), 2)
    assert bool(b1["liquidity_safe"]) is True
    assert bool(b1["recommend"]) is True
    assert bool(out.set_index("bill").loc["B-2", "liquidity_safe"]) is False
    assert bool(out.set_index("bill").loc["B-2", "recommend"]) is False
    assert bool(out.set_index("bill").loc["B-3", "recommend"]) is False
    assert bool(out.set_index("bill").loc["B-4", "liquidity_safe"]) is False


def test_evaluate_discounts_respects_facility_headroom_and_cash_floor() -> None:
    bills = pd.DataFrame([
        {"bill": "F-1", "payee": "Vendor", "amount": 10_000.0, "issued_on": "2026-07-06", "discount_rate": 0.02, "discount_days": 10, "net_days": 30},
    ])
    # With facility headroom sufficient, but explicit min_cash without auto_draw fails cash floor
    cfg_cash_block = _cfg(opening_cash=12_000.0, facility_limit=50_000.0, min_cash=5_000.0, auto_draw=False)
    out_block = evaluate_early_pay_discounts(cfg_cash_block, bills, annual_borrowing_rate=0.08)
    assert bool(out_block.at[0, "liquidity_safe"]) is False
    # With auto_draw=True, revolver headroom covers the temporary draw cleanly
    cfg_auto = _cfg(opening_cash=12_000.0, facility_limit=50_000.0, min_cash=5_000.0, auto_draw=True)
    out_ok = evaluate_early_pay_discounts(cfg_auto, bills, annual_borrowing_rate=0.08)
    assert bool(out_ok.at[0, "liquidity_safe"]) is True
    assert bool(out_ok.at[0, "recommend"]) is True
    # Exhausted revolver with auto_draw=True still fails min_cash ($12k - $9.8k + $2k = $4.2k < $5k)
    cfg_tight = _cfg(opening_cash=12_000.0, facility_limit=2_000.0, min_cash=5_000.0, auto_draw=True)
    out_tight = evaluate_early_pay_discounts(cfg_tight, bills, annual_borrowing_rate=0.08)
    assert bool(out_tight.at[0, "liquidity_safe"]) is False
    assert bool(out_tight.at[0, "recommend"]) is False
    # Empty bills returns empty dataframe with exact columns
    empty = evaluate_early_pay_discounts(cfg_auto, bills.iloc[0:0], annual_borrowing_rate=0.08)
    assert empty.empty


def test_evaluate_discounts_validation_errors() -> None:
    good = pd.DataFrame([
        {"bill": "B-1", "payee": "Vendor", "amount": 1_000.0, "issued_on": "2026-07-06", "discount_rate": 0.02, "discount_days": 10, "net_days": 30},
    ])
    with pytest.raises(ValueError, match="window_start"):
        evaluate_early_pay_discounts(_cfg(window_start=None), good, annual_borrowing_rate=0.08)
    with pytest.raises(ValueError, match="must be a number"):
        evaluate_early_pay_discounts(_cfg(), good, annual_borrowing_rate=False)
    with pytest.raises(ValueError, match="finite non-negative"):
        evaluate_early_pay_discounts(_cfg(), good, annual_borrowing_rate=-0.01)
    with pytest.raises(ValueError, match="missing"):
        evaluate_early_pay_discounts(_cfg(), pd.DataFrame([{"bill": "B-1"}]), annual_borrowing_rate=0.08)
    with pytest.raises(ValueError, match="bill identifier"):
        evaluate_early_pay_discounts(_cfg(), good.assign(bill=" "), annual_borrowing_rate=0.08)
    with pytest.raises(ValueError, match="appear once"):
        evaluate_early_pay_discounts(_cfg(), pd.concat([good, good], ignore_index=True), annual_borrowing_rate=0.08)
    with pytest.raises(ValueError, match="payee name"):
        evaluate_early_pay_discounts(_cfg(), good.assign(payee=" "), annual_borrowing_rate=0.08)
    with pytest.raises(ValueError, match="finite number above 0"):
        evaluate_early_pay_discounts(_cfg(), good.assign(amount=0.0), annual_borrowing_rate=0.08)
    with pytest.raises(ValueError, match="issued_on date"):
        evaluate_early_pay_discounts(_cfg(), good.assign(issued_on=None), annual_borrowing_rate=0.08)
    with pytest.raises(ValueError, match="strictly between 0 and 1"):
        evaluate_early_pay_discounts(_cfg(), good.assign(discount_rate=1.0), annual_borrowing_rate=0.08)
    with pytest.raises(ValueError, match="discount_days"):
        evaluate_early_pay_discounts(_cfg(), good.assign(net_days=10), annual_borrowing_rate=0.08)


def _ref_liquidity_safe(
    weekly: pd.DataFrame,
    cfg: Cash13Config,
    disc_week: int,
    net_week: int,
    net_payment: float,
    discount_amount: float,
) -> bool:
    if disc_week < 1 or disc_week > cfg.weeks:
        return False
    has_fac = "headroom" in weekly.columns
    liq_col = "headroom" if has_fac else "ending_cash"
    if has_fac:
        auto_floor = float(cfg.min_cash) if cfg.auto_draw and cfg.min_cash is not None else 0.0
        liq_floor = max(cfg.headroom_buffer, cfg.min_liquidity or 0.0, auto_floor)
    else:
        liq_floor = max(cfg.min_cash or 0.0, cfg.min_liquidity or 0.0)
    enforce_cash = has_fac and cfg.min_cash is not None and not cfg.auto_draw
    for week in range(disc_week, cfg.weeks + 1):
        delta = -net_payment if week < net_week else discount_amount
        if round(float(weekly.at[week, liq_col]) + delta, 2) < round(liq_floor, 2):
            return False
        if enforce_cash and round(float(weekly.at[week, "ending_cash"]) + delta, 2) < round(float(cfg.min_cash or 0.0), 2):
            return False
    return True


def test_evaluate_discounts_edge_cases_and_scale_parity() -> None:
    start = date(2026, 7, 6)
    edge_bills = pd.DataFrame([
        {"bill": "BEFORE", "payee": "A", "amount": 100.0, "issued_on": start - timedelta(days=50), "discount_rate": 0.02, "discount_days": 5, "net_days": 10},
        {"bill": "AFTER", "payee": "A", "amount": 100.0, "issued_on": start + timedelta(days=70), "discount_rate": 0.02, "discount_days": 5, "net_days": 10},
        {"bill": "SAME_WK", "payee": "A", "amount": 100.0, "issued_on": start, "discount_rate": 0.02, "discount_days": 0, "net_days": 1},
        {"bill": "NET_LATE", "payee": "A", "amount": 100.0, "issued_on": start, "discount_rate": 0.02, "discount_days": 10, "net_days": 120},
        {"bill": "RND_LO", "payee": "A", "amount": 100.004, "issued_on": start, "discount_rate": 0.5, "discount_days": 1, "net_days": 15},
        {"bill": "RND_MID", "payee": "A", "amount": 100.005, "issued_on": start, "discount_rate": 0.5, "discount_days": 1, "net_days": 15},
        {"bill": "RND_HI", "payee": "A", "amount": 100.006, "issued_on": start, "discount_rate": 0.5, "discount_days": 1, "net_days": 15},
    ])
    for cfg in (
        _cfg(opening_cash=60.0, weeks=4, min_cash=10.0),
        _cfg(opening_cash=-50.0, weeks=4),
        _cfg(opening_cash=55.0, weeks=4, facility_limit=500.0, min_cash=10.0, auto_draw=False),
        _cfg(opening_cash=55.0, weeks=4, facility_limit=500.0, min_cash=10.0, auto_draw=True),
    ):
        weekly = cash13_forecast(cfg)
        out = evaluate_early_pay_discounts(cfg, edge_bills, annual_borrowing_rate=0.08)
        for row in out.itertuples(index=False):
            expected = _ref_liquidity_safe(
                weekly, cfg, int(row.discount_week), int(row.net_week),
                float(row.net_payment), float(row.discount_amount),
            )
            assert bool(row.liquidity_safe) is expected

    # NaN in weekly cash still catches a subsequent floor breach and ignores NaN-only prefix
    cfg_nan = _cfg(opening_cash=0.0, weeks=4, min_cash=10.0)
    weekly_breach = pd.DataFrame(
        {"ending_cash": [float("nan"), 100.0, 5.0, 100.0]},
        index=pd.RangeIndex(start=1, stop=5, name="week"),
    )
    lm, lf, _, _ = _liquidity_tables(weekly_breach, cfg_nan)
    assert _range_safe(lm, 0, 2, 4, 50.0, 1.0, lf) is False
    weekly_safe = pd.DataFrame(
        {"ending_cash": [float("nan"), float("nan"), 100.0, 100.0]},
        index=pd.RangeIndex(start=1, stop=5, name="week"),
    )
    lm2, lf2, _, _ = _liquidity_tables(weekly_safe, cfg_nan)
    assert _range_safe(lm2, 0, 2, 4, 50.0, 1.0, lf2) is True

    # Large 2,000 bills x 52 weeks differential parity
    rng = np.random.default_rng(7)
    big_bills = pd.DataFrame({
        "bill": [f"B-{i:04d}" for i in range(2000)],
        "payee": [f"V-{i % 40}" for i in range(2000)],
        "amount": np.round(rng.uniform(500.0, 25_000.0, 2000), 2),
        "issued_on": [start + timedelta(days=int(d)) for d in rng.integers(-15, 300, 2000)],
        "discount_rate": rng.choice([0.005, 0.01, 0.02, 0.025], 2000),
        "discount_days": rng.choice([7, 10, 14], 2000),
        "net_days": rng.choice([30, 45, 60], 2000),
    })
    big_cfg = _cfg(
        opening_cash=500_000.0,
        weeks=52,
        facility_limit=1_000_000.0,
        min_cash=50_000.0,
        auto_draw=False,
        receipts=[WeeklyFlow(name="Sales", amount=100_000.0, start_week=1, recurrence="weekly")],
        disbursements=[WeeklyFlow(name="Ops", amount=95_000.0, start_week=1, recurrence="weekly")],
    )
    big_weekly = cash13_forecast(big_cfg)
    big_out = evaluate_early_pay_discounts(big_cfg, big_bills, annual_borrowing_rate=0.08)
    assert len(big_out) == 2000
    for row in big_out.itertuples(index=False):
        expected = _ref_liquidity_safe(
            big_weekly, big_cfg, int(row.discount_week), int(row.net_week),
            float(row.net_payment), float(row.discount_amount),
        )
        assert bool(row.liquidity_safe) is expected
