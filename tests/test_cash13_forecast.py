from datetime import date
from fractions import Fraction

import pandas as pd
import pytest
from pydantic import ValidationError

from pyfpa.cash13.borrowing_base import BorrowingBaseConfig, borrowing_base_forecast
from pyfpa.cash13.forecast import cash13_forecast
from pyfpa.cash13.schemas import Cash13Config, WeeklyFlow, require_int, require_number


def test_numeric_helpers_accept_none_only_when_optional() -> None:
    assert require_int(None, "week", allow_none=True) is None
    assert require_number(None, "amount", allow_none=True) is None
    with pytest.raises(ValueError, match="week must be a whole number"):
        require_int(None, "week")
    with pytest.raises(ValueError, match="amount must be a number"):
        require_number(None, "amount")


def test_weeklyflow_defaults():
    f = WeeklyFlow(name="Payroll", amount=1000.0, start_week=1)
    assert f.recurrence == "once"
    assert f.end_week is None


def test_weeklyflow_rejects_end_before_start():
    with pytest.raises(ValidationError):
        WeeklyFlow(name="x", amount=1.0, start_week=5, recurrence="weekly", end_week=3)


def test_cash13config_defaults():
    cfg = Cash13Config(opening_cash=500.0)
    assert cfg.weeks == 13
    assert cfg.receipts == []
    assert cfg.disbursements == []


def test_weeklyflow_amount_nonnegative():
    with pytest.raises(ValidationError):
        WeeklyFlow(name="x", amount=-5.0, start_week=1)


def test_forecast_weekly_trajectory():
    cfg = Cash13Config(
        opening_cash=100.0,
        weeks=4,
        receipts=[WeeklyFlow(name="Sales", amount=50.0, start_week=1, recurrence="weekly")],
        disbursements=[
            WeeklyFlow(name="Opex", amount=40.0, start_week=1, recurrence="weekly"),
            WeeklyFlow(name="Rent", amount=200.0, start_week=3, recurrence="once"),
        ],
    )
    df = cash13_forecast(cfg)
    assert list(df.columns) == ["receipts", "disbursements", "net_cash", "ending_cash"]
    assert df.index.tolist() == [1, 2, 3, 4]
    # receipts 50 each week; disb 40,40,240,40
    assert df["receipts"].tolist() == [50.0, 50.0, 50.0, 50.0]
    assert df["disbursements"].tolist() == [40.0, 40.0, 240.0, 40.0]
    # net 10,10,-190,10 ; ending 110,120,-70,-60
    assert df["net_cash"].tolist() == [10.0, 10.0, -190.0, 10.0]
    assert df["ending_cash"].tolist() == [110.0, 120.0, -70.0, -60.0]


def test_forecast_empty_flows_holds_opening_cash():
    cfg = Cash13Config(opening_cash=500.0, weeks=3)
    df = cash13_forecast(cfg)
    assert df["ending_cash"].tolist() == [500.0, 500.0, 500.0]
    assert df["receipts"].sum() == 0.0


@pytest.mark.parametrize("floor", [0, 3000, 1_000_000, 1_000_000_000])
@pytest.mark.parametrize(
    "opening, rate, closing",
    [
        (0.49, 0.52, 0.49),
        (0.50, 0.5199999999, 0.50),
        (0.50, 0.52, 0.50),
        (0.50, 0.5200000001, 0.50 + 0.5200000001 / 104.0),
        (0.51, 0.52, 0.5151),
        (946.50, 0.52, 955.965),
        (947.50, 0.52, 956.975),
    ],
)
def test_auto_draw_keeps_unrounded_interest_at_the_cash_floor(floor, opening, rate, closing):
    # Exactly half a cent rounds to zero for the decision, even at a large floor.
    cfg = Cash13Config(
        weeks=1, opening_cash=floor, min_cash=floor, auto_draw=True,
        opening_drawn=opening, facility_limit=5100, facility_rate=rate,
    )
    week = cash13_forecast(cfg).loc[1]
    interest = week["facility_interest"]
    assert week["drawn_balance"] == closing
    assert week["auto_draws"] == (0.0 if opening == closing else interest)
    assert week["ending_cash"] == (floor - interest if opening == closing else floor)


@pytest.mark.parametrize(
    "debt, limit, rate, charge, draw, cash",
    [
        (1300, 1301.75, 0.07, 1.75, 1.75, 0),
        (5_200_000_000_000_000, 5_281_000_000_000_000, 0.81, 81_000_000_000_000, 81_000_000_000_000, 0),
        (18.50, 18.50, 0.52, 0.185, 0, -0.185),
        (1300, 1301.74, 0.07, 1.75, 1.74, -0.01),
    ],
)
def test_reported_draws_and_deficits_use_the_same_charge_as_cash(debt, limit, rate, charge, draw, cash):
    cfg = Cash13Config(
        weeks=1, opening_cash=0, min_cash=0, auto_draw=True,
        opening_drawn=debt, facility_limit=limit, facility_rate=rate,
    )
    week = cash13_forecast(cfg).loc[1]
    assert week["auto_draws"] == week["facility_draws"] == draw
    assert week["facility_interest"] == charge
    assert week["drawn_balance"] == limit
    assert week["available_facility"] == 0
    assert week["ending_cash"] == week["net_cash"] == week["headroom"] == cash


@pytest.mark.parametrize(
    "receipt, limit, draw, sweep",
    [(0, 1.51, 0.01, 0), (0.02, 10, 0, 0), (0.03, 10, 0, 0.015)],
)
def test_facility_interest_respects_the_cap_and_sweep_threshold(receipt, limit, draw, sweep):
    # The $0.015 charge leaves a $0.005 surplus on the two-cent receipt.
    cfg = Cash13Config(
        weeks=1, opening_cash=3000, min_cash=3000, auto_draw=True, sweep_surplus=True,
        opening_drawn=1.50, facility_limit=limit, facility_rate=0.52,
        receipts=[WeeklyFlow(name="Payment", amount=receipt, start_week=1)],
    )
    week = cash13_forecast(cfg).loc[1]
    assert week["auto_draws"] == pytest.approx(draw, abs=1e-15)
    assert week["auto_repayments"] == pytest.approx(sweep, abs=1e-15)
    assert week["drawn_balance"] == 1.50 + draw - sweep
    assert week["ending_cash"] == 3000 + (receipt - 0.015 + draw - sweep)


@pytest.mark.parametrize("opening, second, next_draw", [(29.50, 0.20, 0.29), (80.50, 0.70, 0.81)])
def test_split_receipts_preserve_half_cent_ties(opening, second, next_draw):
    # $0.30 less $0.295 must not sweep. $0.80 less $0.805 must not draw.
    cfg = Cash13Config(
        weeks=2, opening_cash=3000, min_cash=3000, opening_drawn=opening,
        facility_limit=100, facility_rate=0.52, auto_draw=True, sweep_surplus=True,
        receipts=[
            WeeklyFlow(name="First", amount=0.10, start_week=1),
            WeeklyFlow(name="Second", amount=second, start_week=1),
        ],
    )
    forecast = cash13_forecast(cfg)
    week = forecast.loc[1]
    assert week["auto_draws"] == week["auto_repayments"] == 0.0
    assert week["drawn_balance"] == opening
    assert forecast.loc[2, "receipts"] == 0.0
    assert forecast.loc[2, "auto_draws"] == pytest.approx(next_draw, abs=1e-15)


@pytest.mark.parametrize(
    "cash, debt, rate, limit, receipt, payment, repay, first_draw, principal, next_draw",
    [
        (1000, 5.20, 0.40, 10, 4.59, 0, 4.55, 0, 0.65, 0),
        (3000.20, 0, 0.52, 10, 0, 2000.70, 0, 0.50, 0.50, 0),
        (3000.20, 0, 0.5200000001, 10, 0, 2000.70, 0, 0.50, 0.50, 0.5200000001 / 104),
        (1000, 1.50, 0.52, 1.52, 0, 0, 0, 0.015, 1.515, 0),
        (1000, 1.50, 0.52, 1.5199999999, 0, 0, 0, 0.015, 1.515, 0),
        (1000, 1.50, 0.52, 1.5200000001, 0, 0, 0, 0.015, 1.515, 0.0050000001),
    ],
)
def test_week_two_uses_carried_cash_principal_and_capacity(
    cash, debt, rate, limit, receipt, payment, repay, first_draw, principal, next_draw,
):
    def flow(amount):
        return [WeeklyFlow(name="Scheduled", amount=amount, start_week=1)] if amount else []

    cfg = Cash13Config(
        weeks=2, opening_cash=cash, opening_drawn=debt, facility_rate=rate,
        min_cash=1000, auto_draw=True, facility_limit=limit,
        receipts=flow(receipt), disbursements=flow(payment), facility_repayments=flow(repay),
    )
    forecast = cash13_forecast(cfg)
    assert forecast.at[2, "auto_draws"] == pytest.approx(next_draw, abs=1e-15)
    assert forecast.at[1, "auto_draws"] == pytest.approx(first_draw, abs=1e-15)
    assert forecast.at[1, "ending_cash"] == 1000
    assert forecast.at[1, "drawn_balance"] == principal
    interest = Fraction(str(principal)) * Fraction(str(rate)) / 52
    assert forecast.at[2, "facility_interest"] == float(interest)


def test_cumulative_interest_waits_until_the_week_after_a_half_cent():
    # Thirteen charges of 1/2600 reach exactly half a cent.
    cfg = Cash13Config(
        weeks=14, opening_cash=1, min_cash=1, opening_drawn=1, auto_draw=True,
        facility_limit=2, facility_rate=0.02,
    )
    forecast = cash13_forecast(cfg)
    assert forecast.loc[:13, "auto_draws"].tolist() == [0] * 13
    assert forecast.at[13, "ending_cash"] == 0.995
    assert forecast.at[14, "auto_draws"] == pytest.approx(14 / 2600, abs=1e-15)
    assert forecast.at[14, "ending_cash"] == 1


@pytest.mark.parametrize("debt, sweep", [(1.03, 0), (1.0300000001, 0.0050000001)])
def test_sweep_clips_to_exact_debt_after_scheduled_repayment(debt, sweep):
    cfg = Cash13Config(
        weeks=2, opening_cash=1, min_cash=1, opening_drawn=debt, sweep_surplus=True,
        facility_limit=2, facility_rate=0.52, headroom_buffer=0.10,
        facility_repayments=[WeeklyFlow(name="Principal", amount=1.025, start_week=1)],
        receipts=[WeeklyFlow(name="Sale", amount=2, start_week=2)],
    )
    forecast = cash13_forecast(cfg)
    assert forecast.at[1, "auto_repayments"] == 0
    assert forecast.at[2, "auto_repayments"] == pytest.approx(sweep, abs=1e-15)
    assert forecast.at[2, "drawn_balance"] == (0 if sweep else 0.005)


def test_surplus_sweep_matches_a_borrowing_base_with_the_same_limit():
    cfg = Cash13Config(
        weeks=2, window_start=date(2026, 7, 6), opening_cash=1005, opening_drawn=80,
        min_cash=1000, headroom_buffer=10, sweep_surplus=True, facility_limit=100,
        receipts=[WeeklyFlow(name="Sale", amount=100, start_week=2)],
    )
    invoices = pd.DataFrame([{"invoice": "A", "issued_on": "2026-07-01", "amount": 200}])
    backed = borrowing_base_forecast(cfg, invoices, BorrowingBaseConfig())
    assert backed["effective_limit"].tolist() == [100, 100]
    for frame in (cash13_forecast(cfg), backed):
        assert frame["facility_repayments"].tolist() == [0, 80]
        assert frame["drawn_balance"].tolist() == [80, 0]
        assert frame["ending_cash"].tolist() == [1005, 1025]


def test_half_cent_cash_shortfall_remains_visible_without_a_draw():
    cfg = Cash13Config(weeks=1, opening_cash=0.995, min_cash=1, auto_draw=True, facility_limit=2)
    week = cash13_forecast(cfg).loc[1]
    assert week["auto_draws"] == 0
    assert week["ending_cash"] == 0.995


def test_forecast_biweekly_and_same_week_merge():
    cfg = Cash13Config(
        opening_cash=0.0,
        weeks=5,
        receipts=[WeeklyFlow(name="Amazon", amount=100.0, start_week=1, recurrence="biweekly")],
        disbursements=[
            WeeklyFlow(name="Overhead", amount=10.0, start_week=1, recurrence="weekly"),
            WeeklyFlow(name="Big bill", amount=50.0, start_week=3, recurrence="once"),
        ],
    )
    df = cash13_forecast(cfg)
    # biweekly receipts hit weeks 1,3,5; overhead 10 every week; big bill 50 merges into wk3
    assert df["receipts"].tolist() == [100.0, 0.0, 100.0, 0.0, 100.0]
    assert df["disbursements"].tolist() == [10.0, 10.0, 60.0, 10.0, 10.0]
    # net: 90,-10,40,-10,90 ; ending: 90,80,120,110,200
    assert df["ending_cash"].tolist() == [90.0, 80.0, 120.0, 110.0, 200.0]


@pytest.mark.parametrize(
    "overrides",
    [
        {"receipts": [{"name": "Sales", "amount": 1e308, "start_week": 1}] * 2},
        {"disbursements": [{"name": "Payroll", "amount": 1e308, "start_week": 1}] * 2},
        {"opening_cash": 1e308, "receipts": [{"name": "Sales", "amount": 1e308, "start_week": 1}]},
        {"opening_cash": -1e308, "disbursements": [{"name": "Payroll", "amount": 1e308, "start_week": 1}]},
        {"weeks": 2, "receipts": [{"name": "Sales", "amount": 1e308, "start_week": 1, "recurrence": "weekly"}]},
        {"opening_cash": 1e308, "facility_limit": 1e308},
        {
            "receipts": [{"name": "Sales", "amount": 1e308, "start_week": 1}] * 2,
            "disbursements": [{"name": "Payroll", "amount": 1e308, "start_week": 1}] * 2,
        },
    ],
    ids=["receipt-total", "payment-total", "cash-positive", "cash-negative", "cumulative-cash", "headroom", "offsetting-totals"],
)
def test_forecast_rejects_arithmetic_overflow(overrides):
    # Every supplied amount is finite; summing them must not publish inf or NaN.
    cfg = Cash13Config.model_validate({"opening_cash": 0.0, "weeks": 1, **overrides})
    with pytest.raises(ValueError, match="non-finite"):
        cash13_forecast(cfg)


def test_forecast_preserves_large_finite_results():
    cfg = Cash13Config(
        opening_cash=1e308,
        weeks=1,
        receipts=[WeeklyFlow(name="Sales", amount=1e307, start_week=1)],
        disbursements=[WeeklyFlow(name="Payroll", amount=1e307, start_week=1)],
        facility_limit=1e307,
    )
    frame = cash13_forecast(cfg)
    assert frame["receipts"].tolist() == [1e307]
    assert frame["disbursements"].tolist() == [1e307]
    assert frame["net_cash"].tolist() == [0.0]
    assert frame["ending_cash"].tolist() == [1e308]
    assert frame["headroom"].tolist() == [1.1e308]
