# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

from __future__ import annotations

from datetime import date

import pandas as pd
import pytest

from pyfpa.cash13.discounts import evaluate_early_pay_discounts, implied_annual_rate
from pyfpa.cash13.forecast import cash13_forecast
from pyfpa.cash13.runway import runway_summary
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


@pytest.mark.parametrize(("limit", "rate", "weeks", "floor", "safe"), [
    (4998.00, 0.00, 13, 3000.00, True),
    (4998.00, 0.08, 13, 3000.00, False),
    (5005.68, 0.08, 13, 3000.00, False),
    (5005.69, 0.08, 13, 3000.00, True),
    (5100.00, 0.08, 13, 3000.00, True),
    (4998.00, 0.08, 3, 3000.00, False),
    # Half-cent interest must agree with the forecast on either side of a tie.
    (5010.49, 0.13, 13, 3000.00, True),
    (5010.49, 0.13, 13, 3000.01, False),
])
def test_discount_includes_interest_on_automatic_draws(
    limit: float, rate: float, weeks: int, floor: float, safe: bool,
) -> None:
    # Paying $4,998 in week 2 incurs $7.69 in week 3 at 8%, before the receipt.
    cfg = _cfg(
        opening_cash=floor, min_cash=floor, min_liquidity=floor, weeks=weeks,
        facility_limit=limit, facility_rate=rate, auto_draw=True, sweep_surplus=True,
        receipts=[WeeklyFlow(name="Receipt", amount=5100.0, start_week=4)],
        disbursements=[WeeklyFlow(name="Bill", amount=5100.0, start_week=5)],
    )
    bills = pd.DataFrame([{
        "bill": "Bill", "payee": "Supplier", "amount": 5100.0, "issued_on": "2026-07-06",
        "discount_rate": 0.02, "discount_days": 10, "net_days": 30,
    }])
    result = evaluate_early_pay_discounts(cfg, bills, annual_borrowing_rate=0.08)
    assert bool(result.at[0, "liquidity_safe"]) is safe
    assert bool(result.at[0, "recommend"]) is safe


@pytest.mark.parametrize("cfg", [
    _cfg(
        opening_cash=3000.0, min_cash=3000.0, auto_draw=True, facility_limit=5100.0,
        facility_draws=[WeeklyFlow(name="Committed", amount=200.0, start_week=3)],
        receipts=[WeeklyFlow(name="Receipt", amount=5200.0, start_week=4)],
        disbursements=[WeeklyFlow(name="Both bills", amount=5200.0, start_week=5)],
    ),
    # Sweeping the $102 saving leaves $98 drawn, short of the $150 repayment.
    _cfg(
        opening_cash=3000.0, min_cash=3000.0, auto_draw=True, facility_limit=6000.0,
        opening_drawn=200.0, sweep_surplus=True,
        facility_repayments=[WeeklyFlow(name="Committed", amount=150.0, start_week=6)],
        receipts=[WeeklyFlow(name="Receipt", amount=5200.0, start_week=5)],
        disbursements=[WeeklyFlow(name="Both bills", amount=5200.0, start_week=5)],
    ),
], ids=["draw", "repayment"])
def test_scheduled_flows_only_block_the_conflicting_discount(cfg: Cash13Config) -> None:
    bills = pd.DataFrame([
        {"bill": name, "payee": "Supplier", "amount": amount, "issued_on": "2026-07-06",
         "discount_rate": 0.02, "discount_days": 10, "net_days": 30}
        for name, amount in [("Large", 5100.0), ("Small", 100.0)]
    ])
    results = evaluate_early_pay_discounts(cfg, bills, annual_borrowing_rate=0.08)
    by_bill = results.set_index("bill")
    for column in ("liquidity_safe", "recommend"):
        assert by_bill[column].to_dict() == {"Large": False, "Small": True}


def _large_bill(net_days: int) -> pd.DataFrame:
    return pd.DataFrame([{
        "bill": "Bill", "payee": "Supplier", "amount": 1e306, "issued_on": "2026-07-06",
        "discount_rate": 0.02, "discount_days": 10, "net_days": net_days,
    }])


@pytest.mark.parametrize("auto_draw", [False, True])
def test_large_payment_only_overflows_when_moved_to_another_week(auto_draw: bool) -> None:
    # The base forecast balances. Moving the bill into week 2 overflows payments.
    cfg = _cfg(
        opening_cash=0.0, weeks=3, min_cash=0.0, facility_limit=10_000.0, auto_draw=auto_draw,
        receipts=[WeeklyFlow(name="Receipt", amount=1.79e308, start_week=2)],
        disbursements=[WeeklyFlow(name="Payment", amount=1.79e308, start_week=2)],
    )
    with pytest.raises(ValueError, match="disbursements contains non-finite values"):
        evaluate_early_pay_discounts(cfg, _large_bill(30), annual_borrowing_rate=0.0)

    # Days 10 and 11 fall in week 2. Only the saving changes the week's total.
    rows = evaluate_early_pay_discounts(cfg, _large_bill(11), annual_borrowing_rate=0.0)
    assert rows.at[0, "liquidity_safe"] and rows.at[0, "recommend"]


@pytest.mark.parametrize(("prior", "payment", "column"), [
    (0.0, 1.79e308, "disbursements"),
    (1e306, 1.78e308, "ending_cash"),
])
def test_overflow_precedes_a_later_draw(prior: float, payment: float, column: str) -> None:
    # On the base path the receipt clears the debt before the scheduled draw.
    cfg = _cfg(
        opening_cash=0.0, weeks=4, opening_drawn=10_000.0, facility_limit=10_000.0, sweep_surplus=True,
        disbursements=[WeeklyFlow(name="Prior", amount=prior, start_week=1),
                       WeeklyFlow(name="Payment", amount=payment, start_week=2)],
        receipts=[WeeklyFlow(name="Receipt", amount=1.795e308, start_week=3)],
        facility_draws=[WeeklyFlow(name="Committed", amount=10_000.0, start_week=4)],
    )
    with pytest.raises(ValueError, match=f"{column} contains non-finite values"):
        evaluate_early_pay_discounts(cfg, _large_bill(30), annual_borrowing_rate=0.0)


def test_overflow_precedes_a_draw_in_the_same_week() -> None:
    # Paying early prevents the sweep in week 2, so the week 3 draw also exceeds the limit.
    cfg = _cfg(
        opening_cash=0.0, weeks=3, opening_drawn=10_000.0, facility_limit=10_000.0, sweep_surplus=True,
        receipts=[WeeklyFlow(name="Receipt", amount=10_000.0, start_week=2)],
        disbursements=[WeeklyFlow(name="Payment", amount=1.79e308, start_week=3)],
        facility_draws=[WeeklyFlow(name="Committed", amount=10_000.0, start_week=3)],
    )
    with pytest.raises(ValueError, match="ending_cash contains non-finite values"):
        evaluate_early_pay_discounts(cfg, _large_bill(30), annual_borrowing_rate=0.0)


def test_saving_can_overflow_headroom_even_when_cash_is_finite() -> None:
    cfg = _cfg(
        weeks=3, opening_cash=1.785e308, facility_limit=1e306, sweep_surplus=True,
        receipts=[WeeklyFlow(name="Receipt", amount=1e306, start_week=2)],
        disbursements=[WeeklyFlow(name="Bill", amount=1e306, start_week=2)],
    )
    bills = _large_bill(11).assign(discount_rate=0.5)
    with pytest.raises(ValueError, match="headroom contains non-finite values"):
        evaluate_early_pay_discounts(cfg, bills, annual_borrowing_rate=0.0)


def test_financing_cost_only_rejects_an_unrepresentable_result() -> None:
    bills = _large_bill(2010)
    for rate in (0.1, 1.0):
        row = evaluate_early_pay_discounts(_cfg(), bills, annual_borrowing_rate=rate).iloc[0]
        expected = 9.8e305 * rate * (2000 / 365)
        assert row.financing_cost == pytest.approx(expected)
        assert row.net_saving == pytest.approx(2e304 - expected)
    with pytest.raises(ValueError, match="non-finite financing cost"):
        evaluate_early_pay_discounts(_cfg(), bills, annual_borrowing_rate=100.0)


def test_discount_rounds_the_unscaled_amount_to_cents() -> None:
    bills = _large_bill(60).assign(amount=5.35, discount_rate=0.5)
    row = evaluate_early_pay_discounts(_cfg(), bills, annual_borrowing_rate=0.0).iloc[0]
    assert row.discount_amount == 2.67
    assert row.net_payment == 2.68


def test_large_balances_do_not_round_to_infinity_at_the_cash_floor() -> None:
    cfg = _cfg(opening_cash=1e307, min_cash=9.5e306)
    row = evaluate_early_pay_discounts(cfg, _large_bill(60), annual_borrowing_rate=0.0).iloc[0]
    assert not row.liquidity_safe


@pytest.mark.parametrize(("receipt", "overhead", "offset", "safe"), [
    (1040.00, 942.00, 0, False),
    (1040.07, 942.07, 0, False),
    (1040.13, 942.13, 0, False),
    (1040.069, 942.07, 0, True),
    (1040.071, 942.07, 0, True),
    (1039.99, 942.00, 1e16, True),
    (1040.01, 942.00, 1e16, True),
])
def test_discount_preserves_exact_operating_flows(
    receipt: float, overhead: float, offset: float, safe: bool,
) -> None:
    # A net receipt of 98 funds the discounted bill exactly. Half a cent of
    # interest triggers no draw and leaves 1000.005 below the rounded floor.
    cfg = _cfg(
        weeks=2, opening_cash=1000.01, min_cash=1000.01, opening_drawn=2.0,
        facility_limit=500.0, facility_rate=0.13, auto_draw=True,
        receipts=[
            WeeklyFlow(name="Sales", amount=receipt, start_week=1),
            WeeklyFlow(name="Offset in", amount=offset, start_week=1),
        ],
        disbursements=[
            WeeklyFlow(name="Overhead", amount=overhead, start_week=1),
            WeeklyFlow(name="Offset out", amount=offset, start_week=1),
            WeeklyFlow(name="Bill", amount=100.0, start_week=2),
        ],
    )
    bills = pd.DataFrame([{
        "bill": "Bill", "payee": "Supplier", "amount": 100.0, "issued_on": "2026-07-06",
        "discount_rate": 0.02, "discount_days": 0, "net_days": 7,
    }])
    row = evaluate_early_pay_discounts(cfg, bills, annual_borrowing_rate=0.08).iloc[0]
    assert bool(row.liquidity_safe) is safe
    assert bool(row.recommend) is safe


def test_auto_draw_still_requires_the_rounded_cash_floor() -> None:
    cfg = _cfg(opening_cash=99.125, min_cash=1.13, facility_limit=10.0, auto_draw=True)
    bills = _large_bill(60).assign(amount=100.0)
    row = evaluate_early_pay_discounts(cfg, bills, annual_borrowing_rate=0.0).iloc[0]
    assert not row.liquidity_safe and not row.recommend


def test_offsetting_large_flows_do_not_hide_an_early_payment() -> None:
    cfg = _cfg(
        opening_cash=0.0,
        receipts=[WeeklyFlow(name="Receipt", amount=1e19, start_week=2)],
        disbursements=[WeeklyFlow(name="Payment", amount=1e19, start_week=2)],
    )
    bills = _large_bill(60).assign(amount=100.0)
    row = evaluate_early_pay_discounts(cfg, bills, annual_borrowing_rate=0.0).iloc[0]
    assert not row.liquidity_safe and not row.recommend


def test_large_liquidity_covenant_stays_finite() -> None:
    cfg = _cfg(opening_cash=9e306, min_liquidity=9.5e306, weeks=2)
    frame = cash13_forecast(cfg)
    assert frame["min_liquidity_breach"].tolist() == [True, True]
    assert runway_summary(frame, min_liquidity=cfg.min_liquidity)["min_liquidity_breach_weeks"] == [1, 2]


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
