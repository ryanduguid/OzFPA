# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

from datetime import date

import pandas as pd
import pytest

from pyfpa.au.gst import (
    BasCycle,
    GstAssumptions,
    bas_schedule,
    gst_weekly_flows,
    monthly_gst,
)


@pytest.fixture
def net_gst(months):
    revenue = pd.Series(100000.0, index=months)
    purchases = pd.Series(40000.0, index=months)
    return monthly_gst(revenue, purchases)


def test_monthly_gst_computes_net(months):
    revenue = pd.Series(100000.0, index=months)
    purchases = pd.Series(40000.0, index=months)
    frame = monthly_gst(revenue, purchases)
    assert frame.loc[months[0], "output_gst"] == pytest.approx(10000.0)
    assert frame.loc[months[0], "input_gst"] == pytest.approx(4000.0)
    assert frame.loc[months[0], "net_gst"] == pytest.approx(6000.0)


def test_gst_free_revenue_share_reduces_output_gst(months):
    revenue = pd.Series(100000.0, index=months)
    purchases = pd.Series(0.0, index=months)
    frame = monthly_gst(revenue, purchases, GstAssumptions(taxable_sales_pct=0.6))
    assert frame.loc[months[0], "output_gst"] == pytest.approx(6000.0)


def test_mismatched_indexes_rejected(months):
    revenue = pd.Series(100000.0, index=months)
    purchases = pd.Series(40000.0, index=months[:6])
    with pytest.raises(ValueError, match="same monthly index"):
        monthly_gst(revenue, purchases)


def test_quarterly_bas_schedule_dates(net_gst):
    schedule = bas_schedule(net_gst["net_gst"], GstAssumptions(bas_cycle=BasCycle.QUARTERLY))
    assert len(schedule) == 4
    assert schedule["due_date"].tolist() == [
        date(2026, 10, 28),  # Sep quarter
        date(2027, 3, 2),    # Dec quarter; 28 February 2027 is a Sunday, 1 March WA Labour Day
        date(2027, 4, 28),   # Mar quarter
        date(2027, 7, 28),   # Jun quarter
    ]
    assert schedule["amount"].tolist() == pytest.approx([18000.0] * 4)


def test_a_schedule_keeps_the_nominal_date_apart_from_the_effective_date(net_gst):
    schedule = bas_schedule(net_gst["net_gst"], GstAssumptions(bas_cycle=BasCycle.QUARTERLY))
    assert schedule["nominal_due_date"].tolist()[1] == date(2027, 2, 28)
    assert schedule["due_date"].tolist()[1] == date(2027, 3, 2)


def test_partial_quarter_excluded(months):
    # 8 months: Jul-Feb = Sep + Dec quarters complete, Mar quarter partial.
    partial = pd.Series(6000.0, index=months[:8])
    schedule = bas_schedule(partial, GstAssumptions(bas_cycle=BasCycle.QUARTERLY))
    assert len(schedule) == 2


def test_monthly_bas_schedule_dates(net_gst):
    schedule = bas_schedule(net_gst["net_gst"], GstAssumptions(bas_cycle=BasCycle.MONTHLY))
    assert len(schedule) == 12
    assert schedule["due_date"].iloc[0] == date(2026, 8, 21)
    assert schedule["due_date"].iloc[-1] == date(2027, 7, 21)


def test_refund_position_flows_back(months):
    revenue = pd.Series(10000.0, index=months)
    purchases = pd.Series(90000.0, index=months)  # heavy capex period
    frame = monthly_gst(revenue, purchases)
    schedule = bas_schedule(frame["net_gst"], GstAssumptions(bas_cycle=BasCycle.QUARTERLY))
    assert (schedule["amount"] < 0).all()
    receipts, disbursements = gst_weekly_flows(schedule, window_start=date(2026, 10, 1))
    assert disbursements == []
    assert len(receipts) == 1  # only the Sep-quarter refund lands in 13 weeks
    assert receipts[0].amount > 0


def _refund_schedule(months):
    frame = monthly_gst(pd.Series(10000.0, index=months), pd.Series(90000.0, index=months))
    return bas_schedule(frame["net_gst"], GstAssumptions(bas_cycle=BasCycle.QUARTERLY))


def test_a_refund_arrives_on_the_date_the_caller_expects(months):
    schedule = _refund_schedule(months)
    # Due 28 October (week 4); the caller expects the money on 20 November (week 8).
    receipts, disbursements = gst_weekly_flows(
        schedule, window_start=date(2026, 10, 1), expected_receipt_on={"2027Q1": date(2026, 11, 20)}
    )
    assert disbursements == []
    assert [(flow.name, flow.start_week) for flow in receipts] == [("BAS 2027Q1", 8)]
    assert receipts[0].amount == -schedule["amount"].iloc[0]


def test_an_expected_receipt_date_moves_only_the_refund_row(months):
    refund = _refund_schedule(months).iloc[[0]]
    # A payment row sharing the refund's label keeps its own due date (28 October, week 4).
    schedule = pd.concat([refund, refund.assign(amount=500.0)], ignore_index=True)
    receipts, disbursements = gst_weekly_flows(
        schedule, window_start=date(2026, 10, 1), expected_receipt_on={"2027Q1": date(2026, 11, 20)}
    )
    assert [flow.start_week for flow in receipts] == [8]
    assert [(flow.start_week, flow.amount) for flow in disbursements] == [(4, 500.0)]
    # Expected after the window closes: the refund leaves the forecast and the payment stays.
    receipts, disbursements = gst_weekly_flows(
        schedule, window_start=date(2026, 10, 1), expected_receipt_on={"2027Q1": date(2027, 1, 15)}
    )
    assert receipts == []
    assert [(flow.start_week, flow.amount) for flow in disbursements] == [(4, 500.0)]


def test_a_refund_expected_past_the_window_is_left_out(months):
    receipts, _ = gst_weekly_flows(
        _refund_schedule(months), window_start=date(2026, 10, 1), expected_receipt_on={"2027Q1": date(2027, 1, 15)}
    )
    assert receipts == []


@pytest.mark.parametrize("label", ["2027Q2", "2031Q1"])
def test_an_expected_receipt_date_needs_a_refund_in_that_period(net_gst, label):
    # net_gst's quarters are payments, and 2031Q1 is not in the schedule at all.
    schedule = bas_schedule(net_gst["net_gst"], GstAssumptions(bas_cycle=BasCycle.QUARTERLY))
    with pytest.raises(ValueError, match="no refund"):
        gst_weekly_flows(schedule, window_start=date(2026, 10, 1), expected_receipt_on={label: date(2026, 11, 20)})


def test_gst_weekly_flows_maps_due_dates_to_weeks(net_gst):
    schedule = bas_schedule(net_gst["net_gst"], GstAssumptions(bas_cycle=BasCycle.QUARTERLY))
    receipts, disbursements = gst_weekly_flows(schedule, window_start=date(2026, 10, 1))
    assert receipts == []
    assert len(disbursements) == 1
    flow = disbursements[0]
    # 28 Oct is 27 days after 1 Oct -> week 4.
    assert flow.start_week == 4
    assert flow.amount == pytest.approx(18000.0)
    assert flow.recurrence == "once"


def test_gst_weekly_flows_drops_out_of_window(net_gst):
    schedule = bas_schedule(net_gst["net_gst"], GstAssumptions(bas_cycle=BasCycle.QUARTERLY))
    receipts, disbursements = gst_weekly_flows(
        schedule, window_start=date(2026, 8, 1), weeks=4
    )
    assert receipts == [] and disbursements == []


@pytest.mark.parametrize("values", [
    [6000.0, float("nan"), 6000.0],
    [float("nan")] * 3,
    [6000.0, float("inf"), 6000.0],
])
def test_bas_rejects_missing_or_non_finite_amounts(values):
    series = pd.Series(values, index=pd.period_range("2026-07", periods=3, freq="M"))
    with pytest.raises(ValueError, match="finite"):
        bas_schedule(series)


@pytest.mark.parametrize("index", [
    pd.PeriodIndex(["2026-07"] * 3, freq="M"),
    pd.PeriodIndex(["2026-07", None, "2026-09"], freq="M"),
    pd.period_range("2026Q1", periods=3, freq="Q"),
    pd.date_range("2026-07-01", periods=3),
    pd.PeriodIndex(["2026-07", "2026-09", "2026-10"], freq="M"),
])
def test_bas_rejects_invalid_monthly_index(index):
    with pytest.raises(ValueError, match="monthly|unique|missing"):
        bas_schedule(pd.Series([6000.0] * 3, index=index))


def test_monthly_gst_rejects_missing_purchases():
    index = pd.period_range("2026-07", periods=3, freq="M")
    with pytest.raises(ValueError, match="finite"):
        monthly_gst(pd.Series(100.0, index=index), pd.Series([10.0, None, 10.0], index=index))


def test_zero_quarter_is_valid():
    index = pd.period_range("2026-07", periods=3, freq="M")
    assert bas_schedule(pd.Series(0.0, index=index))["amount"].tolist() == [0.0]


@pytest.mark.parametrize("rate", [-0.1, float("nan"), float("inf"), -float("inf")])
def test_invalid_rate_cannot_enter_gst_forecast(rate):
    with pytest.raises(ValueError, match="gst_rate"):
        GstAssumptions(gst_rate=rate)


@pytest.mark.parametrize(("taxable", "creditable", "output", "inputs", "net"), [
    (1.0, 1.0, 1200.0, 400.0, 800.0),
    (0.0, 1.0, 0.0, 400.0, -400.0),
    (0.0, 0.0, 0.0, 0.0, 0.0),
    (0.5, 0.75, 600.0, 300.0, 300.0),
])
def test_sales_and_purchase_credit_shares_are_independent(taxable, creditable, output, inputs, net):
    index = pd.period_range("2026-07", periods=3, freq="M")
    frame = monthly_gst(
        pd.Series(12000.0, index=index),
        pd.Series(4000.0, index=index),
        GstAssumptions(taxable_sales_pct=taxable, creditable_purchases_pct=creditable),
    )
    assert frame["output_gst"].tolist() == pytest.approx([output] * 3)
    assert frame["input_gst"].tolist() == pytest.approx([inputs] * 3)
    assert frame["net_gst"].tolist() == pytest.approx([net] * 3)
    assert bas_schedule(frame["net_gst"])["amount"].tolist() == pytest.approx([net * 3])


def test_explicit_zero_rate_remains_a_valid_scenario():
    index = pd.period_range("2026-07", periods=1, freq="M")
    frame = monthly_gst(
        pd.Series(12000.0, index=index), pd.Series(4000.0, index=index),
        GstAssumptions(gst_rate=0.0),
    )
    assert frame.iloc[0].tolist() == [0.0, 0.0, 0.0]


def test_bas_rejects_amounts_that_are_not_numbers():
    series = pd.Series([6000.0, "6000", 6000.0], index=pd.period_range("2026-07", periods=3, freq="M"))
    with pytest.raises(ValueError, match="monthly amounts must be finite numbers"):
        bas_schedule(series)


@pytest.mark.parametrize("weeks", [0, -1, True, 1.5])
def test_weekly_flows_refuse_a_window_that_would_drop_every_payment(net_gst, weeks):
    with pytest.raises(ValueError, match="whole number of weeks, 1 or more"):
        gst_weekly_flows(bas_schedule(net_gst["net_gst"]), date(2026, 10, 26), weeks)
