import json

import pandas as pd
import pytest

from pyfpa.cash13.briefing import _require_whole_cents
from pyfpa.cash13.forecast import cash13_forecast
from pyfpa.cash13.reforecast import reforecast_from_actuals
from pyfpa.cash13.runway import funding_gap, runway_summary
from pyfpa.cash13.scenarios import Scenario, compare_scenarios
from pyfpa.cash13.schemas import Cash13Config, WeeklyFlow
from pyfpa.mcp_server import _cash13_workbook


def test_runway_identifies_trough_and_first_negative():
    cfg = Cash13Config(
        opening_cash=100.0,
        weeks=4,
        receipts=[WeeklyFlow(name="Sales", amount=50.0, start_week=1, recurrence="weekly")],
        disbursements=[
            WeeklyFlow(name="Opex", amount=40.0, start_week=1, recurrence="weekly"),
            WeeklyFlow(name="Rent", amount=200.0, start_week=3, recurrence="once"),
        ],
    )
    summary = runway_summary(cash13_forecast(cfg))
    # ending cash: 110,120,-70,-60 -> trough -70 at week 3; first negative week 3
    assert summary["min_cash"] == -70.0
    assert summary["min_week"] == 3
    assert summary["first_negative_week"] == 3


def test_runway_none_when_always_positive():
    # Dips at week 2 but never goes negative, so min_week is a real trough (not week 1).
    cfg = Cash13Config(
        opening_cash=1000.0,
        weeks=3,
        receipts=[WeeklyFlow(name="Sales", amount=10.0, start_week=1, recurrence="weekly")],
        disbursements=[WeeklyFlow(name="OneOff", amount=30.0, start_week=2, recurrence="once")],
    )
    summary = runway_summary(cash13_forecast(cfg))
    # ending cash: 1010, 990, 1000 -> trough 990 at week 2; never negative
    assert summary["first_negative_week"] is None
    assert summary["min_cash"] == 990.0
    assert summary["min_week"] == 2


def _lumpy_config(**facility):
    # ending cash: 110, 120, -70, -60
    return Cash13Config(
        opening_cash=100.0,
        weeks=4,
        receipts=[WeeklyFlow(name="Sales", amount=50.0, start_week=1, recurrence="weekly")],
        disbursements=[
            WeeklyFlow(name="Opex", amount=40.0, start_week=1, recurrence="weekly"),
            WeeklyFlow(name="Rent", amount=200.0, start_week=3, recurrence="once"),
        ],
        **facility,
    )


def test_headroom_is_ending_cash_plus_the_facility_limit():
    weekly = cash13_forecast(_lumpy_config(facility_limit=100.0))
    assert weekly["headroom"].tolist() == [210.0, 220.0, 30.0, 40.0]
    # The limit is capacity, not a draw: raw cash is unchanged.
    assert weekly["ending_cash"].tolist() == [110.0, 120.0, -70.0, -60.0]


def test_first_breach_week_tests_headroom_below_zero_by_default():
    within = runway_summary(cash13_forecast(_lumpy_config(facility_limit=100.0)))
    assert within["min_headroom"] == 30.0
    assert within["first_headroom_breach_week"] is None
    over = runway_summary(cash13_forecast(_lumpy_config(facility_limit=60.0)))
    assert over["min_headroom"] == -10.0
    assert over["first_headroom_breach_week"] == 3


def test_first_breach_week_tests_headroom_below_a_stated_buffer():
    weekly = cash13_forecast(_lumpy_config(facility_limit=100.0))
    # Headroom of exactly the buffer is not a breach; a cent less is.
    assert runway_summary(weekly, headroom_buffer=30.0)["first_headroom_breach_week"] is None
    assert runway_summary(weekly, headroom_buffer=30.01)["first_headroom_breach_week"] == 3


def test_a_zero_limit_still_reports_headroom_equal_to_cash():
    summary = runway_summary(cash13_forecast(_lumpy_config(facility_limit=0.0)))
    assert summary["min_headroom"] == -70.0
    assert summary["first_headroom_breach_week"] == 3


def test_without_a_limit_the_forecast_and_summary_are_unchanged():
    weekly = cash13_forecast(_lumpy_config())
    assert "headroom" not in weekly.columns
    assert set(runway_summary(weekly)) == {"min_cash", "min_week", "first_negative_week", "negative_weeks"}


def test_runway_names_every_week_below_zero():
    # ending cash: 110, 120, -70, -60
    assert runway_summary(cash13_forecast(_lumpy_config()))["negative_weeks"] == [3, 4]


def test_a_recovered_week_is_not_named():
    cfg = _lumpy_config().model_copy(update={"weeks": 5, "receipts": [
        WeeklyFlow(name="Sales", amount=50.0, start_week=1, recurrence="weekly"),
        WeeklyFlow(name="Refund", amount=300.0, start_week=4, recurrence="once"),
    ]})
    # ending cash: 110, 120, -70, 240, 250
    assert runway_summary(cash13_forecast(cfg))["negative_weeks"] == [3]


def test_runway_names_every_week_headroom_is_below_the_buffer():
    weekly = cash13_forecast(_lumpy_config(facility_limit=100.0))
    # headroom: 210, 220, 30, 40
    summary = runway_summary(weekly, headroom_buffer=35.0)
    assert summary["headroom_breach_weeks"] == [3]
    assert runway_summary(weekly, headroom_buffer=50.0)["headroom_breach_weeks"] == [3, 4]


def test_a_week_ending_at_exactly_zero_is_not_named():
    cfg = _lumpy_config().model_copy(update={"opening_cash": 170.0})
    # ending cash: 180, 190, 0, 10
    assert runway_summary(cash13_forecast(cfg))["negative_weeks"] == []


def test_headroom_exactly_at_the_buffer_is_not_named():
    weekly = cash13_forecast(_lumpy_config(facility_limit=100.0))
    # headroom: 210, 220, 30, 40
    assert runway_summary(weekly, headroom_buffer=30.0)["headroom_breach_weeks"] == []
    assert runway_summary(weekly, headroom_buffer=40.0)["headroom_breach_weeks"] == [3]


@pytest.mark.parametrize("bad", [-1.0, float("nan"), float("inf")])
def test_a_bad_limit_or_buffer_is_refused(bad):
    with pytest.raises(ValueError):
        _lumpy_config(facility_limit=bad)
    with pytest.raises(ValueError):
        _lumpy_config(facility_limit=100.0, headroom_buffer=bad)
    if bad != float("inf"):
        weekly = cash13_forecast(_lumpy_config(facility_limit=100.0))
        with pytest.raises(ValueError, match="headroom_buffer"):
            runway_summary(weekly, headroom_buffer=bad)


def test_a_buffer_without_a_limit_is_refused():
    with pytest.raises(ValueError, match="facility_limit"):
        _lumpy_config(headroom_buffer=10.0)


def test_scenarios_carry_the_limit_and_buffer_into_the_comparison():
    cfg = _lumpy_config(facility_limit=100.0, headroom_buffer=50.0)
    frame = compare_scenarios(cfg, [Scenario(name="more rent", add_disbursements=[
        WeeklyFlow(name="Extra", amount=100.0, start_week=4, recurrence="once")])])
    assert frame.loc["base", "first_headroom_breach_week"] == 3
    assert frame.loc["more rent", "min_headroom"] == -60.0
    plain = compare_scenarios(_lumpy_config(), [])
    assert "first_headroom_breach_week" not in plain.columns


def _cent_exact(last_outflow: float, **facility):
    # $1,000.30 less $1,000.10 and the last outflow; with $0.20 float arithmetic leaves about -1.1e-13, not $0.00.
    return Cash13Config(
        opening_cash=1000.30,
        weeks=2,
        disbursements=[
            WeeklyFlow(name="Fake bill", amount=1000.10, start_week=1),
            WeeklyFlow(name="Fake fee", amount=last_outflow, start_week=1),
        ],
        **facility,
    )


def test_a_cent_exact_zero_balance_is_not_below_zero():
    summary = runway_summary(cash13_forecast(_cent_exact(0.20)))
    assert summary["negative_weeks"] == []
    assert summary["first_negative_week"] is None
    summary = runway_summary(cash13_forecast(_cent_exact(0.21)))
    assert summary["negative_weeks"] == [1, 2]
    assert summary["first_negative_week"] == 1


def test_headroom_exactly_on_the_buffer_to_the_cent_is_not_a_breach():
    weekly = cash13_forecast(_cent_exact(0.20, facility_limit=100.0))
    summary = runway_summary(weekly, headroom_buffer=100.0)
    assert summary["headroom_breach_weeks"] == []
    assert summary["first_headroom_breach_week"] is None
    weekly = cash13_forecast(_cent_exact(0.21, facility_limit=100.0))
    summary = runway_summary(weekly, headroom_buffer=100.0)
    assert summary["headroom_breach_weeks"] == [1, 2]
    assert summary["first_headroom_breach_week"] == 1


@pytest.mark.parametrize(("opening", "buffer", "breaches"), [(-100.0, 0.005, []), (-99.99, 0.015, [1])])
def test_a_half_cent_buffer_rounds_half_to_even_like_the_headroom(opening, buffer, breaches):
    # round() would give 0.01 for both buffers; the Rust port rounds like pandas.
    weekly = cash13_forecast(Cash13Config(opening_cash=opening, weeks=1, facility_limit=100.0))
    assert runway_summary(weekly, headroom_buffer=buffer)["headroom_breach_weeks"] == breaches


def test_facility_draws_and_repayments_keep_cash_plus_unused_credit_constant():
    # With 100 cash and a 500 limit, drawing +200 then repaying 80 leaves cash + unused credit at 600 throughout.
    cfg = Cash13Config(
        opening_cash=100.0,
        weeks=3,
        facility_limit=500.0,
        facility_draws=[WeeklyFlow(name="Line draw", amount=200.0, start_week=2)],
        facility_repayments=[WeeklyFlow(name="Line repay", amount=80.0, start_week=3)],
    )
    weekly = cash13_forecast(cfg)
    assert weekly["ending_cash"].tolist() == [100.0, 300.0, 220.0]
    assert weekly["facility_draws"].tolist() == [0.0, 200.0, 0.0]
    assert weekly["facility_repayments"].tolist() == [0.0, 0.0, 80.0]
    assert weekly["drawn_balance"].tolist() == [0.0, 200.0, 120.0]
    assert weekly["available_facility"].tolist() == [500.0, 300.0, 380.0]
    assert weekly["headroom"].tolist() == [600.0, 600.0, 600.0]


def test_opening_drawn_reduces_unused_credit_and_tracks_headroom_independently_of_cash_trough():
    # Week 1: operating loss -50 + draw +200 -> cash 250, drawn 350, available 150, headroom 400 (min_headroom).
    # Week 2: operating profit +10 + repay 200 -> cash 60 (min_cash), drawn 150, available 350, headroom 410.
    cfg = Cash13Config(
        opening_cash=100.0,
        weeks=2,
        facility_limit=500.0,
        opening_drawn=150.0,
        headroom_buffer=405.0,
        receipts=[WeeklyFlow(name="Sales", amount=10.0, start_week=2)],
        disbursements=[WeeklyFlow(name="Bill", amount=50.0, start_week=1)],
        facility_draws=[WeeklyFlow(name="Draw", amount=200.0, start_week=1)],
        facility_repayments=[WeeklyFlow(name="Repay", amount=200.0, start_week=2)],
    )
    weekly = cash13_forecast(cfg)
    summary = runway_summary(weekly, headroom_buffer=cfg.headroom_buffer)
    assert weekly["ending_cash"].tolist() == [250.0, 60.0]
    assert weekly["drawn_balance"].tolist() == [350.0, 150.0]
    assert weekly["available_facility"].tolist() == [150.0, 350.0]
    assert weekly["headroom"].tolist() == [400.0, 410.0]
    assert summary["min_cash"] == 60.0
    assert summary["min_week"] == 2
    assert summary["min_headroom"] == 400.0
    assert summary["first_headroom_breach_week"] == 1
    assert summary["headroom_breach_weeks"] == [1]


def test_repayment_edges_clamp_float_drift_and_refuse_over_repayment_and_overflow():
    # Cent-exact full repayment leaves -1.1e-13 float drift, which clamps cleanly to 0.0.
    exact = Cash13Config(
        opening_cash=2000.0,
        weeks=1,
        facility_limit=2000.0,
        opening_drawn=1000.30,
        facility_repayments=[
            WeeklyFlow(name="Repay A", amount=1000.10, start_week=1),
            WeeklyFlow(name="Repay B", amount=0.20, start_week=1),
        ],
    )
    weekly = cash13_forecast(exact)
    assert weekly["drawn_balance"].tolist() == [0.0]
    assert weekly["available_facility"].tolist() == [2000.0]
    # A cent over the drawn balance is refused.
    over = Cash13Config(
        opening_cash=2000.0,
        weeks=1,
        facility_limit=2000.0,
        opening_drawn=100.0,
        facility_repayments=[WeeklyFlow(name="Over", amount=100.01, start_week=1)],
    )
    with pytest.raises(ValueError, match="facility repayments exceed drawn balance in week 1"):
        cash13_forecast(over)
    # Non-finite overflow in debt projection raises ValueError.
    overflow = Cash13Config(
        opening_cash=1e308,
        weeks=1,
        facility_limit=1e308,
        opening_drawn=0.0,
        facility_draws=[WeeklyFlow(name="Huge", amount=1e308, start_week=1)],
    )
    with pytest.raises(ValueError, match="non-finite"):
        cash13_forecast(overflow)


def test_drawn_debt_rejects_opening_and_scheduled_draws_above_facility_limit():
    # Exact full draw at opening is allowed (available_facility == 0.0).
    exact_open = Cash13Config(opening_cash=100.0, weeks=1, facility_limit=500.0, opening_drawn=500.0)
    assert cash13_forecast(exact_open)["available_facility"].tolist() == [0.0]

    # Opening drawn above facility_limit is refused at validation.
    with pytest.raises(ValueError, match="opening_drawn exceeds facility_limit"):
        Cash13Config(opening_cash=100.0, weeks=1, facility_limit=500.0, opening_drawn=600.0)

    # Scheduled draw exceeding facility_limit by even 1 cent raises ValueError.
    over_draw = Cash13Config(
        opening_cash=100.0,
        weeks=2,
        facility_limit=500.0,
        opening_drawn=200.0,
        facility_draws=[WeeklyFlow(name="Too big", amount=300.01, start_week=2)],
    )
    with pytest.raises(ValueError, match="facility draws exceed facility_limit in week 2"):
        cash13_forecast(over_draw)

    # Cent-exact draws hitting facility_limit with float drift clamp cleanly to facility_limit.
    drift_limit = Cash13Config(
        opening_cash=100.0,
        weeks=1,
        facility_limit=1000.30,
        opening_drawn=0.0,
        facility_draws=[
            WeeklyFlow(name="Draw A", amount=1000.10, start_week=1),
            WeeklyFlow(name="Draw B", amount=0.20, start_week=1),
        ],
    )
    df = cash13_forecast(drift_limit)
    assert df["drawn_balance"].tolist() == [1000.30]
    assert df["available_facility"].tolist() == [0.0]


def test_facility_rate_deducts_weekly_interest_and_interacts_with_liquidity_policy():
    # Rate 0.052 -> 0.001 per week (exact):
    # W1: opening_drawn 200 -> interest 0.20; draw 100 -> cash 199.80, drawn 300, avail 200, headroom 399.80.
    # W2: opening_drawn 300 -> interest 0.30; repay 50 -> cash 149.50, drawn 250, avail 250, headroom 399.50.
    cfg = Cash13Config(
        opening_cash=100.0,
        weeks=2,
        facility_limit=500.0,
        opening_drawn=200.0,
        facility_rate=0.052,
        facility_draws=[WeeklyFlow(name="Draw", amount=100.0, start_week=1)],
        facility_repayments=[WeeklyFlow(name="Repay", amount=50.0, start_week=2)],
    )
    df = cash13_forecast(cfg)
    assert df["facility_interest"].tolist() == pytest.approx([0.20, 0.30])
    assert df["net_cash"].tolist() == pytest.approx([99.80, -50.30])
    assert df["ending_cash"].tolist() == pytest.approx([199.80, 149.50])
    assert df["drawn_balance"].tolist() == pytest.approx([300.0, 250.0])
    assert df["headroom"].tolist() == pytest.approx([399.80, 399.50])

    # Auto-draw covers an interest outflow that pushes cash below min_cash.
    auto_cfg = Cash13Config(
        opening_cash=50.0,
        weeks=1,
        facility_limit=500.0,
        opening_drawn=200.0,
        facility_rate=0.052,
        min_cash=50.0,
        auto_draw=True,
    )
    auto_df = cash13_forecast(auto_cfg)
    assert auto_df["facility_interest"].tolist() == pytest.approx([0.20])
    assert auto_df["auto_draws"].tolist() == pytest.approx([0.20])
    assert auto_df["ending_cash"].tolist() == pytest.approx([50.0])
    assert auto_df["drawn_balance"].tolist() == pytest.approx([200.20])

    # Zero facility_rate still emits the facility_interest column with 0.0.
    zero_df = cash13_forecast(Cash13Config(opening_cash=100.0, weeks=1, facility_limit=500.0, facility_rate=0.0))
    assert zero_df["facility_interest"].tolist() == [0.0]

    # Validation: requires facility_limit and finite number in [0, 1].
    with pytest.raises(ValueError, match="facility_rate needs a facility_limit"):
        Cash13Config(opening_cash=100.0, facility_rate=0.08)
    for bad_rate in (-0.01, 1.01, True, "0.08", float("nan"), float("inf")):
        with pytest.raises(ValueError):
            Cash13Config.model_validate({"opening_cash": 100.0, "facility_limit": 500.0, "facility_rate": bad_rate})


def test_debt_fields_require_facility_limit_and_valid_numbers():
    for bad in (
        {"opening_drawn": 10.0},
        {"facility_draws": [{"name": "Draw", "amount": 10.0, "start_week": 1}]},
        {"facility_repayments": [{"name": "Repay", "amount": 10.0, "start_week": 1}]},
    ):
        with pytest.raises(ValueError, match="facility_limit"):
            Cash13Config.model_validate({"opening_cash": 100.0, **bad})
    for bad_drawn in (True, "5", -1.0, float("nan"), float("inf")):
        with pytest.raises(ValueError):
            Cash13Config.model_validate({"opening_cash": 100.0, "facility_limit": 500.0, "opening_drawn": bad_drawn})
    with pytest.raises(ValueError, match="window_start"):
        Cash13Config.model_validate({
            "opening_cash": 100.0,
            "facility_limit": 500.0,
            "facility_draws": [{"name": "Monthly", "amount": 10.0, "start_week": 1, "recurrence": "monthly", "anchor_date": "2026-10-05"}],
        })


def test_auto_draw_and_surplus_sweep_manage_facility_with_hysteresis():
    # Week 1: 100 - 80 = 20 (< min_cash 50) -> auto-draw 30 -> cash 50, drawn 30.
    # Week 2: 50 + 15 = 65 (in [50, 70] hysteresis band: min_cash 50 + buffer 20) -> no draw, no sweep.
    # Week 3: 65 + 25 = 90 (> 70) -> sweep 20 -> cash 70, drawn 10.
    # Week 4: 70 + 50 = 120 (> 70, surplus 50 > drawn 10) -> sweep 10 -> cash 110, drawn 0.
    cfg = Cash13Config(
        opening_cash=100.0,
        weeks=4,
        facility_limit=100.0,
        min_cash=50.0,
        headroom_buffer=20.0,
        auto_draw=True,
        sweep_surplus=True,
        receipts=[
            WeeklyFlow(name="W2", amount=15.0, start_week=2),
            WeeklyFlow(name="W3", amount=25.0, start_week=3),
            WeeklyFlow(name="W4", amount=50.0, start_week=4),
        ],
        disbursements=[WeeklyFlow(name="Bill", amount=80.0, start_week=1)],
    )
    weekly = cash13_forecast(cfg)
    assert weekly["auto_draws"].tolist() == [30.0, 0.0, 0.0, 0.0]
    assert weekly["auto_repayments"].tolist() == [0.0, 0.0, 20.0, 10.0]
    assert weekly["facility_draws"].tolist() == [30.0, 0.0, 0.0, 0.0]
    assert weekly["facility_repayments"].tolist() == [0.0, 0.0, 20.0, 10.0]
    assert weekly["ending_cash"].tolist() == [50.0, 65.0, 70.0, 110.0]
    assert weekly["drawn_balance"].tolist() == [30.0, 30.0, 10.0, 0.0]
    assert weekly["available_facility"].tolist() == [70.0, 70.0, 90.0, 100.0]
    assert weekly["headroom"].tolist() == [120.0, 135.0, 160.0, 210.0]


def test_auto_draw_caps_at_available_facility_and_ignores_float_drift():
    capped = Cash13Config(
        opening_cash=10.0,
        weeks=1,
        facility_limit=50.0,
        opening_drawn=30.0,
        min_cash=50.0,
        auto_draw=True,
    )
    df = cash13_forecast(capped)
    # Deficit is 40, only 20 available -> draws 20, cash ends at 30, facility maxed at 50.
    assert df["auto_draws"].tolist() == [20.0]
    assert df["ending_cash"].tolist() == [30.0]
    assert df["drawn_balance"].tolist() == [50.0]
    assert df["available_facility"].tolist() == [0.0]

    # Cent-exact balance of -1.1e-13 against min_cash=0.0 triggers no phantom draw.
    drift = _cent_exact(0.20, facility_limit=100.0, min_cash=0.0, auto_draw=True)
    drift_df = cash13_forecast(drift)
    assert drift_df["auto_draws"].tolist() == [0.0, 0.0]
    assert drift_df["drawn_balance"].tolist() == [0.0, 0.0]


def test_sweep_surplus_without_min_cash_and_policy_overflow_refusal():
    sweep = Cash13Config(
        opening_cash=80.0,
        weeks=1,
        facility_limit=200.0,
        opening_drawn=100.0,
        sweep_surplus=True,
    )
    df = cash13_forecast(sweep)
    assert df["auto_repayments"].tolist() == [80.0]
    assert df["ending_cash"].tolist() == [0.0]
    assert df["drawn_balance"].tolist() == [20.0]

    overflow = Cash13Config(
        opening_cash=1e308,
        weeks=1,
        facility_limit=100.0,
        min_cash=50.0,
        auto_draw=True,
        receipts=[WeeklyFlow(name="Huge", amount=1e308, start_week=1)],
    )
    with pytest.raises(ValueError, match="non-finite"):
        cash13_forecast(overflow)


def test_min_liquidity_covenant_flags_with_and_without_facility_and_in_scenarios():
    # With facility: headroom is [210, 220, 30, 40].
    with_fac = _lumpy_config(facility_limit=100.0, min_liquidity=35.0)
    df = cash13_forecast(with_fac)
    assert df["min_liquidity_breach"].tolist() == [False, False, True, False]
    summary = runway_summary(df, min_liquidity=35.0)
    assert summary["first_min_liquidity_breach_week"] == 3
    assert summary["min_liquidity_breach_weeks"] == [3]
    # Exact cent match is not a breach.
    assert runway_summary(df, min_liquidity=30.0)["min_liquidity_breach_weeks"] == []

    # Without facility: liquidity is ending_cash [110, 120, -70, -60].
    no_fac = _lumpy_config(min_liquidity=115.0)
    no_fac_df = cash13_forecast(no_fac)
    assert no_fac_df["min_liquidity_breach"].tolist() == [True, False, True, True]
    no_fac_sum = runway_summary(no_fac_df, min_liquidity=115.0)
    assert no_fac_sum["first_min_liquidity_breach_week"] == 1
    assert no_fac_sum["min_liquidity_breach_weeks"] == [1, 3, 4]

    # Scenarios propagate min_liquidity covenant columns.
    comp = compare_scenarios(
        with_fac,
        [Scenario(name="extra inflow", add_receipts=[WeeklyFlow(name="Grant", amount=20.0, start_week=1)])],
    )
    assert comp.loc["base", "first_min_liquidity_breach_week"] == 3
    assert comp.loc["extra inflow", "min_liquidity_breach_weeks"] == []


def test_funding_gap_solver_handles_none_cash_liquidity_both_and_round_trip():
    # Ending cash: [110, 120, -70, -60]; with facility 100 -> headroom [210, 220, 30, 40].
    df = cash13_forecast(_lumpy_config(facility_limit=100.0))

    # Compliant case: no gap (with and without min_liquidity).
    clear_df = cash13_forecast(Cash13Config(opening_cash=200.0, weeks=2))
    clear = funding_gap(clear_df, min_cash=100.0, min_liquidity=150.0)
    assert clear == {
        "required_funding": 0.0,
        "cash_gap": 0.0,
        "cash_gap_week": None,
        "liquidity_gap": 0.0,
        "liquidity_gap_week": None,
        "binding_constraint": "none",
        "peak_week": None,
    }
    assert funding_gap(clear_df, min_cash=100.0) == clear

    # Cash-only call (min_liquidity omitted).
    cash_only = funding_gap(df, min_cash=50.0)
    assert cash_only == {
        "required_funding": 120.0,
        "cash_gap": 120.0,
        "cash_gap_week": 3,
        "liquidity_gap": 0.0,
        "liquidity_gap_week": None,
        "binding_constraint": "min_cash",
        "peak_week": 3,
    }

    # Cash-binding: min_cash=50 -> cash_gap=120 at wk 3; min_liquidity=100 -> liq_gap=70 at wk 3.
    cash_bound = funding_gap(df, min_cash=50.0, min_liquidity=100.0)
    assert cash_bound == {
        "required_funding": 120.0,
        "cash_gap": 120.0,
        "cash_gap_week": 3,
        "liquidity_gap": 70.0,
        "liquidity_gap_week": 3,
        "binding_constraint": "min_cash",
        "peak_week": 3,
    }

    # Liquidity-binding: min_cash=0 -> cash_gap=70; min_liquidity=150 -> liq_gap=120 at wk 3.
    liq_bound = funding_gap(df, min_cash=0.0, min_liquidity=150.0)
    assert liq_bound["binding_constraint"] == "min_liquidity"
    assert liq_bound["required_funding"] == 120.0
    assert liq_bound["peak_week"] == 3

    # Tied constraints: cash_gap == liquidity_gap == 70 -> binding="both".
    tied = funding_gap(df, min_cash=0.0, min_liquidity=100.0)
    assert tied["binding_constraint"] == "both"
    assert tied["required_funding"] == 70.0
    assert tied["peak_week"] == 3

    # Without facility, min_liquidity checks ending_cash directly.
    no_fac_gap = funding_gap(cash13_forecast(_lumpy_config()), min_cash=0.0, min_liquidity=20.0)
    assert no_fac_gap["liquidity_gap"] == 90.0
    assert no_fac_gap["binding_constraint"] == "min_liquidity"

    # Round-trip proof: injecting required_funding into opening_cash clears both constraints.
    funded_cfg = _lumpy_config(facility_limit=100.0, min_liquidity=150.0).model_copy(
        update={"opening_cash": 100.0 + liq_bound["required_funding"]}
    )
    funded_df = cash13_forecast(funded_cfg)
    assert funding_gap(funded_df, min_cash=0.0, min_liquidity=150.0)["required_funding"] == 0.0
    assert funded_df["min_liquidity_breach"].tolist() == [False, False, False, False]


def test_liquidity_policy_validation_and_downstream_boundaries():
    with pytest.raises(ValueError, match="auto_draw and sweep_surplus need a facility_limit"):
        Cash13Config(opening_cash=100.0, min_cash=50.0, auto_draw=True)
    with pytest.raises(ValueError, match="auto_draw and sweep_surplus need a facility_limit"):
        Cash13Config(opening_cash=100.0, sweep_surplus=True)
    with pytest.raises(ValueError, match="auto_draw needs min_cash"):
        Cash13Config(opening_cash=100.0, facility_limit=100.0, auto_draw=True)

    for bad_flag in (1, 0, "true"):
        with pytest.raises(ValueError, match="must be a boolean"):
            Cash13Config.model_validate({"opening_cash": 100.0, "facility_limit": 100.0, "auto_draw": bad_flag})
        with pytest.raises(ValueError, match="must be a boolean"):
            Cash13Config.model_validate({"opening_cash": 100.0, "facility_limit": 100.0, "sweep_surplus": bad_flag})

    for bad_num in (True, "5", -1.0, float("nan"), float("inf")):
        with pytest.raises(ValueError):
            Cash13Config.model_validate({"opening_cash": 100.0, "min_cash": bad_num})
        with pytest.raises(ValueError):
            Cash13Config.model_validate({"opening_cash": 100.0, "min_liquidity": bad_num})

    weekly = cash13_forecast(_lumpy_config(facility_limit=100.0))
    for bad in (True, -1.0, float("nan"), float("inf")):
        with pytest.raises(ValueError, match="min_liquidity"):
            runway_summary(weekly, min_liquidity=bad)
        with pytest.raises(ValueError, match="min_cash"):
            funding_gap(weekly, min_cash=bad)
        with pytest.raises(ValueError, match="min_liquidity"):
            funding_gap(weekly, min_liquidity=bad)

    with pytest.raises(ValueError, match="auto_draw or sweep_surplus"):
        reforecast_from_actuals(
            Cash13Config(opening_cash=100.0, facility_limit=100.0, min_cash=50.0, auto_draw=True),
            {},
            [],
            [],
            [],
            [],
        )
    with pytest.raises(ValueError, match="min_cash"):
        _require_whole_cents(Cash13Config(opening_cash=100.0, min_cash=10.005))
    with pytest.raises(ValueError, match="min_liquidity"):
        _require_whole_cents(Cash13Config(opening_cash=100.0, min_liquidity=10.005))


@pytest.mark.parametrize("opening, breaches, late", [(500, [2, 3], "3"), (5000, [], None)])
def test_the_liquidity_floor_reaches_the_command_the_mcp_tool_and_the_workbook(tmp_path, run_cli, opening, breaches, late):
    (tmp_path / "cash13.yaml").write_text(
        f"opening_cash: {opening}\nweeks: 3\nmin_liquidity: 400\nfacility_limit: 100\n"
        "disbursements:\n  - {name: Rent, amount: 150, start_week: 1, recurrence: weekly}\n", encoding="utf-8")
    (tmp_path / "scenarios.yaml").write_text(
        "scenarios:\n  - name: Late rent\n    disbursements:\n      - {name: Rent, delay_weeks: 1}\n", encoding="utf-8")
    out = tmp_path / "cash13.xlsx"
    result = run_cli("cash13", str(tmp_path), "--config", str(tmp_path / "cash13.yaml"), "--out", str(out),
                     "--scenarios", str(tmp_path / "scenarios.yaml"))
    # Before the fix a plan that never broke the floor was refused as 'missing cells are not reportable'.
    assert result.returncode == 0, result.stdout
    runway = json.loads(result.stdout)["data"]["runway"]
    assert runway["min_liquidity_breach_weeks"] == breaches
    assert runway["first_min_liquidity_breach_week"] == (breaches[0] if breaches else None)
    scenarios = pd.read_excel(out, sheet_name="Scenarios", dtype=object).set_index("scenario")
    shown = scenarios.at["Late rent", "min_liquidity_breach_weeks"]
    assert (None if pd.isna(shown) else str(shown)) == late
    reply = _cash13_workbook(tmp_path, {"config": "cash13.yaml", "out": "mcp.xlsx"})
    assert reply["runway"] == runway
