import pytest

from pyfpa.cash13.forecast import cash13_forecast
from pyfpa.cash13.runway import runway_summary
from pyfpa.cash13.scenarios import Scenario, compare_scenarios
from pyfpa.cash13.schemas import Cash13Config, WeeklyFlow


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


def test_the_lowest_week_is_the_first_of_weeks_equal_to_the_cent():
    # Week 1 closes at exactly $0.00; week 2 adds $0.30 less $0.10 and $0.20, about -5.6e-17.
    cfg = Cash13Config(
        opening_cash=1000.0,
        weeks=2,
        receipts=[WeeklyFlow(name="Fake receipt", amount=0.30, start_week=2)],
        disbursements=[
            WeeklyFlow(name="Fake bill", amount=1000.0, start_week=1),
            WeeklyFlow(name="Fake fee", amount=0.10, start_week=2),
            WeeklyFlow(name="Fake charge", amount=0.20, start_week=2),
        ],
    )
    weekly = cash13_forecast(cfg)
    assert weekly["ending_cash"].iloc[1] < 0
    summary = runway_summary(weekly)
    assert (summary["min_week"], summary["min_cash"], summary["negative_weeks"]) == (1, 0.0, [])
