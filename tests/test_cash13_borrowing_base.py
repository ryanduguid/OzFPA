# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

from __future__ import annotations

from datetime import date

import pandas as pd
import pytest

from pyfpa.cash13.borrowing_base import (
    BorrowingBaseConfig,
    borrowing_base_forecast,
    borrowing_base_schedule,
)
from pyfpa.cash13.schemas import Cash13Config, WeeklyFlow


def _cfg(**overrides: object) -> Cash13Config:
    params: dict[str, object] = {
        "opening_cash": 10_000.0,
        "weeks": 4,
        "window_start": date(2026, 7, 6),
        "facility_limit": 100_000.0,
    }
    params.update(overrides)
    return Cash13Config(**params)  # type: ignore[arg-type]


def test_schedule_preserves_invoice_order_at_half_cent_boundary() -> None:
    ar = pd.DataFrame({
        "invoice": ["A", "B", "C"],
        "amount": [0.10, 0.20, 2.60],
        "issued_on": "2026-07-06",
    })
    schedule = borrowing_base_schedule(_cfg(), ar, BorrowingBaseConfig())
    assert schedule["borrowing_base"].tolist() == [2.47] * 4


def test_schedule_applies_85_percent_under_90_day_ar_eligibility() -> None:
    # Week 1 ends 2026-07-12: INV-1 issued 2026-06-01 (41d < 90 -> eligible),
    # INV-2 issued 2026-04-13 (90d >= 90 -> ineligible!),
    # INV-3 issued 2026-07-15 (future -> not open until week 2),
    # INV-1 collected in week 2 (drops out of AR in week 2).
    ar = pd.DataFrame([
        {"invoice": "INV-1", "amount": 50_000.0, "issued_on": "2026-06-01", "week": 2},
        {"invoice": "INV-2", "amount": 20_000.0, "issued_on": "2026-04-13", "week": None},
        {"invoice": "INV-3", "amount": 40_000.0, "issued_on": "2026-07-15", "week": None},
    ])
    sched = borrowing_base_schedule(_cfg(), ar, BorrowingBaseConfig())
    assert sched.at[1, "eligible_ar"] == 50_000.0
    assert sched.at[1, "ineligible_ar"] == 20_000.0
    assert sched.at[1, "borrowing_base"] == 42_500.0
    assert sched.at[1, "effective_limit"] == 42_500.0
    # Week 2: INV-1 collected, INV-3 now open -> 40k * 0.85 = 34k
    assert sched.at[2, "eligible_ar"] == 40_000.0
    assert sched.at[2, "borrowing_base"] == 34_000.0


def test_schedule_caps_at_facility_limit_with_inventory_and_reserves() -> None:
    ar = pd.DataFrame([{"invoice": "A1", "amount": 120_000.0, "issued_on": "2026-07-01"}])
    base = BorrowingBaseConfig(ar_advance_rate=0.85, inventory_advance_rate=0.50, reserves=5_000.0)
    sched = borrowing_base_schedule(
        _cfg(facility_limit=100_000.0, weeks=2),
        ar,
        base,
        inventory_by_week=[30_000.0, 0.0],
    )
    # Week 1: 102,000 + 15,000 - 5,000 = 112,000 capped at facility_limit 100,000
    assert sched.at[1, "borrowing_base"] == 112_000.0
    assert sched.at[1, "effective_limit"] == 100_000.0
    # Without facility_limit, effective_limit equals borrowing_base
    sched_uncapped = borrowing_base_schedule(
        _cfg(facility_limit=None, weeks=2),
        ar,
        base,
        inventory_by_week=[30_000.0, 0.0],
    )
    assert sched_uncapped.at[1, "effective_limit"] == 112_000.0


def test_forecast_auto_draw_caps_at_borrowing_base_and_flags_overadvance() -> None:
    ar = pd.DataFrame([
        {"invoice": "INV-1", "amount": 40_000.0, "issued_on": "2026-04-20", "week": None},
    ])
    # Week 1 ends 2026-07-12 (83d -> eligible, BB=34,000); Week 2 ends 2026-07-19 (90d -> ineligible, BB=0!)
    cfg = _cfg(
        weeks=2,
        opening_cash=5_000.0,
        opening_drawn=20_000.0,
        min_cash=10_000.0,
        auto_draw=True,
        min_liquidity=5_000.0,
        disbursements=[WeeklyFlow(name="Payroll", amount=15_000.0, start_week=1)],
    )
    out = borrowing_base_forecast(cfg, ar, BorrowingBaseConfig())
    # Week 1: cash drops to -10k, needs 20k to hit min_cash=10k, but BB=34k & drawn=20k -> max auto_draw=14k!
    assert out.at[1, "facility_draws"] == 14_000.0
    assert out.at[1, "drawn_balance"] == 34_000.0
    assert out.at[1, "available_facility"] == 0.0
    assert out.at[1, "overadvance"] == 0.0
    assert bool(out.at[1, "overadvance_breach"]) is False
    assert bool(out.at[1, "min_liquidity_breach"]) is True
    # Week 2: INV-1 ages to 90 days -> BB collapses to 0, drawn=34k -> overadvance=34k!
    assert out.at[2, "borrowing_base"] == 0.0
    assert out.at[2, "overadvance"] == 34_000.0
    assert bool(out.at[2, "overadvance_breach"]) is True


def test_forecast_repayment_validation_and_rounding_zero() -> None:
    ar = pd.DataFrame([{"invoice": "I1", "amount": 50_000.0, "issued_on": "2026-07-01"}])
    cfg_over = _cfg(
        weeks=1,
        opening_drawn=1_000.0,
        facility_repayments=[WeeklyFlow(name="Repay", amount=1_500.0, start_week=1)],
    )
    with pytest.raises(ValueError, match="repayments exceed drawn balance"):
        borrowing_base_forecast(cfg_over, ar, BorrowingBaseConfig())
    # Tiny float residue under half a cent rounds cleanly to 0 drawn
    cfg_tiny = _cfg(
        weeks=1,
        opening_drawn=100.0,
        facility_repayments=[WeeklyFlow(name="Repay", amount=100.001, start_week=1)],
    )
    out = borrowing_base_forecast(cfg_tiny, ar, BorrowingBaseConfig())
    assert out.at[1, "drawn_balance"] == 0.0


def test_borrowing_base_validation_errors() -> None:
    ar = pd.DataFrame([{"invoice": "I1", "amount": 1_000.0, "issued_on": "2026-07-01"}])
    with pytest.raises(ValueError, match="borrowing base parameter"):
        BorrowingBaseConfig(ar_advance_rate=True)
    with pytest.raises(ValueError, match="max_ar_age_days"):
        BorrowingBaseConfig(max_ar_age_days=90.5)  # type: ignore[arg-type]
    with pytest.raises(ValueError, match="window_start"):
        borrowing_base_schedule(_cfg(window_start=None), ar, BorrowingBaseConfig())
    with pytest.raises(ValueError, match="missing"):
        borrowing_base_schedule(_cfg(), pd.DataFrame([{"invoice": "I1"}]), BorrowingBaseConfig())
    with pytest.raises(ValueError, match="invoice identifier"):
        borrowing_base_schedule(_cfg(), pd.DataFrame([{"invoice": " ", "amount": 100, "issued_on": "2026-07-01"}]), BorrowingBaseConfig())
    with pytest.raises(ValueError, match="appear once"):
        borrowing_base_schedule(_cfg(), pd.DataFrame([{"invoice": "I1", "amount": 100, "issued_on": "2026-07-01"}, {"invoice": "I1", "amount": 50, "issued_on": "2026-07-01"}]), BorrowingBaseConfig())
    with pytest.raises(ValueError, match="finite number above 0"):
        borrowing_base_schedule(_cfg(), pd.DataFrame([{"invoice": "I1", "amount": -5, "issued_on": "2026-07-01"}]), BorrowingBaseConfig())
    with pytest.raises(ValueError, match="issued_on date"):
        borrowing_base_schedule(_cfg(), pd.DataFrame([{"invoice": "I1", "amount": 50, "issued_on": None}]), BorrowingBaseConfig())
    with pytest.raises(ValueError, match="collection week"):
        borrowing_base_schedule(_cfg(weeks=2), pd.DataFrame([{"invoice": "I1", "amount": 50, "issued_on": "2026-07-01", "week": 5}]), BorrowingBaseConfig())
    with pytest.raises(ValueError, match="inventory_by_week must have"):
        borrowing_base_schedule(_cfg(weeks=2), ar, BorrowingBaseConfig(), inventory_by_week=[10.0])
    with pytest.raises(ValueError, match="finite non-negative number"):
        borrowing_base_schedule(_cfg(weeks=1), ar, BorrowingBaseConfig(), inventory_by_week=[-1.0])
    with pytest.raises(ValueError, match="borrowing_base_forecast does not support facility_rate"):
        borrowing_base_forecast(_cfg(weeks=1, facility_rate=0.08), ar, BorrowingBaseConfig())


def test_amounts_past_the_float_range_are_refused():
    issued = {"issued_on": date(2026, 7, 1)}
    base = BorrowingBaseConfig()
    cfg = Cash13Config(opening_cash=1.0, weeks=1, window_start=date(2026, 7, 6))
    huge = pd.DataFrame([{"invoice": "A", "amount": 1.7e308, **issued}, {"invoice": "B", "amount": 1.7e308, **issued}])
    with pytest.raises(ValueError, match="eligible_ar contains non-finite values"):
        borrowing_base_schedule(cfg, huge, base)
    flush = cfg.model_copy(update={
        "opening_cash": 1.7e308, "receipts": [WeeklyFlow(name="Sale", amount=1.7e308, start_week=1)]})
    with pytest.raises(ValueError, match="ending_cash contains non-finite values"):
        borrowing_base_forecast(flush, huge.head(1).assign(amount=100.0), base)
