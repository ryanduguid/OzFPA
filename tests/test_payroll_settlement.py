# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0
# Modified to cover fixed-width payroll inputs and their settlement.

"""Payroll costs turned into dated settlement events, monthly cash and liabilities.

The payroll frame is written by hand for June to August 2026 so every expected
figure can be followed. Due-date rules are supplied by each test; this module
carries no statutory calendar of its own.
"""

from datetime import date, timedelta

import numpy as np
import pandas as pd
import pytest

from pyfpa.au.payroll_settlement import (
    SettlementEvent,
    monthly_settlement,
    settlement_events,
    settlement_weekly_flows,
)

MONTHS = pd.period_range("2026-06", "2026-08", freq="M")
FRIDAYS = {
    "2026-06": [date(2026, 6, 5), date(2026, 6, 12), date(2026, 6, 19), date(2026, 6, 26)],
    "2026-07": [date(2026, 7, 3), date(2026, 7, 10), date(2026, 7, 17), date(2026, 7, 24), date(2026, 7, 31)],
    "2026-08": [date(2026, 8, 7), date(2026, 8, 14), date(2026, 8, 21), date(2026, 8, 28)],
}
PAYDAYS = [day for month in FRIDAYS.values() for day in month]


def _payroll(**overrides: list[float]) -> pd.DataFrame:
    columns = {
        "gross_wages": [4000.0, 5000.0, 4000.0],
        "bonuses": [0.0, 0.0, 0.0],
        "super_guarantee": [480.0, 600.0, 480.0],
        "payroll_tax": [1000.0, 1100.0, 1000.0],
        "workers_comp": [80.0, 100.0, 80.0],
        "leave_provisions": [300.0, 300.0, 300.0],
    }
    columns.update(overrides)
    return pd.DataFrame(columns, index=MONTHS)


from tests.conftest import seventh_of_next_month  # noqa: E402


def twenty_first_of_next_month(day: date) -> date:
    return seventh_of_next_month(day).replace(day=21)


def seven_days_later(day: date) -> date:
    return day + timedelta(days=7)


RULES = {
    "payg_withholding": twenty_first_of_next_month,
    "super_guarantee": seven_days_later,
    "payroll_tax": seventh_of_next_month,
    "workers_comp": seventh_of_next_month,
}


def _events(payroll=None, paydays=PAYDAYS, rules=RULES, rate=0.2, **kwargs):
    return settlement_events(
        _payroll() if payroll is None else payroll, paydays,
        payg_withholding_rate_assumption=rate, due_rules=rules, **kwargs,
    )


def _of(events, component, month=None):
    return [e for e in events if e.component == component and (month is None or str(e.source_period) == month)]


@pytest.mark.parametrize(("dtype", "amount"), [
    ("int64", 2**62), ("uint64", 2**63), ("Int64", 2**62), ("UInt64", 2**63),
])
def test_whole_wages_and_bonus_cannot_wrap_before_payment(dtype: str, amount: int) -> None:
    payroll = pd.DataFrame(
        {"gross_wages": [amount], "bonuses": [amount], "super_guarantee": [0],
         "payroll_tax": [0], "workers_comp": [0]},
        index=MONTHS[:1], dtype=dtype,
    )
    events = settlement_events(payroll, PAYDAYS[:1], payg_withholding_rate_assumption=0, due_rules={})
    assert [(event.component, event.amount) for event in events] == [("net_wages", 2 * amount)]
    assert monthly_settlement(events, MONTHS).iloc[0]["total_cash"] == 2 * amount


def test_numpy_integers_in_object_columns_cannot_wrap() -> None:
    payroll = _payroll().astype(object)
    for column in ("gross_wages", "bonuses"):
        payroll.at[MONTHS[0], column] = np.uint64(2**63)
    events = _events(payroll=payroll, rate=0)
    assert sum(e.amount for e in _of(events, "net_wages", "2026-06")) == 2**64


@pytest.mark.parametrize("rows", [0, 3])
def test_repeated_pay_columns_cannot_replace_a_wage(rows: int) -> None:
    payroll = _payroll().head(rows)
    with pytest.raises(ValueError, match="duplicate payroll columns"):
        _events(payroll=pd.concat([payroll, payroll[["gross_wages"]]], axis=1), paydays=[])


def test_bonus_refusal_precedes_missing_monthly_costs() -> None:
    payroll = _payroll(bonuses=[1.0, 0.0, 0.0]).drop(columns="workers_comp")
    with pytest.raises(ValueError, match="regular earnings only"):
        settlement_events(payroll, PAYDAYS, role_withholding=[], due_rules=RULES)


def test_missing_wage_is_the_first_missing_amount() -> None:
    with pytest.raises(KeyError) as error:
        _events(payroll=pd.DataFrame(index=MONTHS))
    assert error.value.args == ("gross_wages",)


def test_empty_payroll_needs_no_amount_columns() -> None:
    assert settlement_events(pd.DataFrame(), [], payg_withholding_rate_assumption=0, due_rules={}) == []


def test_gross_pay_is_split_equally_across_the_months_paydays():
    events = _events()
    # July: 5,000 over five Fridays is 1,000 a payday; 20% withheld.
    net = _of(events, "net_wages", "2026-07")
    withheld = _of(events, "payg_withholding", "2026-07")
    assert [e.amount for e in net] == pytest.approx([800.0] * 5)
    assert [e.amount for e in withheld] == pytest.approx([200.0] * 5)
    assert [e.obligation_date for e in net] == FRIDAYS["2026-07"]
    # Net wages leave on the payday itself.
    assert all(e.due_date == e.cash_date == e.obligation_date for e in net)
    # Super follows each payday: 600 over five paydays.
    assert [e.amount for e in _of(events, "super_guarantee", "2026-07")] == pytest.approx([120.0] * 5)


def test_monthly_costs_arise_at_month_end_and_leave_provisions_are_not_settled():
    events = _events()
    [tax] = _of(events, "payroll_tax", "2026-06")
    assert (tax.obligation_date, tax.due_date, tax.amount) == (date(2026, 6, 30), date(2026, 7, 7), 1000.0)
    assert not [e for e in events if e.component == "leave_provisions"]


def test_a_june_obligation_paid_in_july_is_a_june_liability():
    table = monthly_settlement(_events(), MONTHS)
    assert table.loc[MONTHS[0], "payroll_tax_obligations"] == pytest.approx(1000.0)
    assert table.loc[MONTHS[0], "payroll_tax_cash"] == pytest.approx(0.0)
    assert table.loc[MONTHS[0], "payroll_tax_closing"] == pytest.approx(1000.0)
    assert table.loc[MONTHS[1], "payroll_tax_cash"] == pytest.approx(1000.0)
    # August's tax is due 7 September, after the last month, so it stays owed.
    assert table.loc[MONTHS[2], "payroll_tax_closing"] == pytest.approx(1000.0)


def test_closing_liabilities_roll_forward_exactly_and_cash_adds_up_to_the_events():
    events = _events()
    table = monthly_settlement(events, MONTHS)
    for component in ("net_wages", "payg_withholding", "super_guarantee", "payroll_tax", "workers_comp"):
        previous = 0.0
        for month in MONTHS:
            row = table.loc[month]
            assert row[f"{component}_closing"] == pytest.approx(
                previous + row[f"{component}_obligations"] - row[f"{component}_cash"])
            previous = row[f"{component}_closing"]
    for month in MONTHS:
        dated = sum(e.amount for e in events if pd.Period(e.cash_date, freq="M") == month)
        assert table.loc[month, "total_cash"] == pytest.approx(dated)


def test_weekly_flows_hold_only_payments_inside_the_window():
    def paid(on: date, amount: float) -> SettlementEvent:
        return SettlementEvent("payroll_tax", MONTHS[0] - 1, date(2026, 5, 31), on, on, amount)

    # The window runs from Monday 29 June for 4 weeks, to Sunday 26 July. Each
    # amount is unique, so the result shows which payment landed in which week.
    events = [paid(date(2026, 6, 28), 1.0), paid(date(2026, 6, 29), 2.0), paid(date(2026, 7, 5), 3.0),
              paid(date(2026, 7, 6), 4.0), paid(date(2026, 7, 26), 5.0), paid(date(2026, 7, 27), 6.0)]
    flows = settlement_weekly_flows(events, date(2026, 6, 29), weeks=4)
    assert [(f.name, f.amount, f.start_week) for f in flows] == [
        ("payroll_tax 2026-05", 2.0, 1), ("payroll_tax 2026-05", 3.0, 1),
        ("payroll_tax 2026-05", 4.0, 2), ("payroll_tax 2026-05", 5.0, 4),
    ]


def test_paying_early_moves_only_the_cash_date():
    events = _events(pay_days_before_due={"payroll_tax": 2})
    [tax] = _of(events, "payroll_tax", "2026-06")
    assert (tax.due_date, tax.cash_date) == (date(2026, 7, 7), date(2026, 7, 5))


def test_settled_history_cannot_erase_a_small_opening_liability():
    day, paid = date(2026, 5, 29), date(2026, 6, 21)
    month = MONTHS[0] - 1
    history = SettlementEvent("payg_withholding", month, day, day, day, 1e16)
    unpaid = SettlementEvent("payg_withholding", month, day, paid, paid, 1.0)
    row = monthly_settlement([history, unpaid], MONTHS).iloc[0]
    assert row["payg_withholding_cash"] == 1
    assert row["payg_withholding_closing"] == 0


@pytest.mark.parametrize(("amount", "earlier", "reason"), [
    (1e16, True, "closing"),
    (1e16, False, "obligations"),
    (1e308, False, "non-finite"),
])
def test_payroll_refuses_to_lose_a_liability(amount, earlier, reason):
    first, later = date(2026, 6, 5), date(2026, 7, 8)
    day = date(2026, 5, 29) if earlier else first
    large = SettlementEvent("payg_withholding", MONTHS[0], first, later, later, amount)
    small = SettlementEvent("payg_withholding", MONTHS[0], day, later, later, 1.0)
    events = [large, small] if amount < 1e308 else [large, large]
    with pytest.raises(ValueError, match=reason):
        monthly_settlement(events, MONTHS)


def test_small_payroll_residuals_accumulate_across_months():
    later = date(2026, 9, 1)
    events = [
        SettlementEvent("payg_withholding", period, period.start_time.date(), later, later, amount)
        for period, amount in zip(pd.period_range("2026-05", periods=3, freq="M"), [1e16, 7.5e-7, 7.5e-7], strict=True)
    ]
    june = monthly_settlement(events, pd.PeriodIndex(MONTHS[:1]))
    assert june.iloc[0]["payg_withholding_closing"] == 1e16
    with pytest.raises(ValueError, match="closing .*2026-07"):
        monthly_settlement(events, pd.PeriodIndex(MONTHS[:2]))


def test_obligations_before_the_first_month_open_the_liability():
    opening = SettlementEvent("payg_withholding", MONTHS[0] - 1, date(2026, 5, 29),
                              date(2026, 6, 21), date(2026, 6, 21), 900.0)
    table = monthly_settlement([opening, *_events()], MONTHS)
    # 900 owed at the start, paid 21 June; June's own withholding (800) is due 21 July.
    assert table.loc[MONTHS[0], "payg_withholding_cash"] == pytest.approx(900.0)
    assert table.loc[MONTHS[0], "payg_withholding_closing"] == pytest.approx(800.0)


@pytest.mark.parametrize(
    ("kwargs", "message"),
    [
        ({"rules": {k: v for k, v in RULES.items() if k != "payroll_tax"}}, "payroll_tax has costs but no due rule"),
        ({"paydays": [d for d in PAYDAYS if d.month != 7]}, "2026-07 has payroll costs but no payday"),
        ({"paydays": [*PAYDAYS, date(2026, 9, 4)]}, "2026-09-04 falls outside the payroll months"),
        ({"paydays": [*PAYDAYS, PAYDAYS[0]]}, "repeated"),
        ({"rate": 1.0}, "payg_withholding_rate_assumption"),
        ({"rate": -0.1}, "payg_withholding_rate_assumption"),
        ({"rules": {**RULES, "payroll_tax": lambda d: d - timedelta(days=1)}}, "due before it arises"),
        ({"pay_days_before_due": {"payroll_tax": 40}}, "paid before it arises"),
        ({"rules": {**RULES, "overtime": seven_days_later}}, "unknown component"),
        ({"pay_days_before_due": {"super_guarentee": 3}}, "pay_days_before_due names an unknown component"),
        ({"pay_days_before_due": {"super_guarantee": -3}}, "whole days, 0 or more"),
        ({"pay_days_before_due": {"super_guarantee": 1.5}}, "whole days, 0 or more"),
        # A net wages rule would otherwise be accepted and ignored.
        ({"rules": {**RULES, "net_wages": seven_days_later}}, "net_wages fall due on each payday"),
        # June's bonus reversal leaves negative gross pay, which no payment can settle.
        ({"payroll": _payroll(bonuses=[-5000.0, 0.0, 0.0])}, "finite amount of 0 or more"),
        ({"payroll": _payroll(super_guarantee=[float("nan"), 600.0, 480.0])}, "finite amount of 0 or more"),
    ],
)
def test_settlement_refuses_what_it_cannot_place(kwargs, message):
    with pytest.raises(ValueError, match=message):
        _events(**kwargs)


@pytest.mark.parametrize(
    ("amount", "reason"),
    [(-float.fromhex("0x1p-1074"), "finite amount of 0 or more"),
     (float.fromhex("0x1p-1074"), "too small to split across paydays")],
)
def test_a_payday_cost_cannot_disappear_when_split(amount, reason):
    payroll = _payroll(super_guarantee=[amount, 600.0, 480.0])
    with pytest.raises(ValueError, match=reason):
        _events(payroll=payroll)


@pytest.mark.parametrize("rate", [0.25, 0.5, 0.75])
def test_gross_cannot_disappear_when_split_at_the_assumed_rate(rate):
    payroll = _payroll(gross_wages=[float.fromhex("0x1p-1074"), 5000.0, 4000.0])
    with pytest.raises(ValueError, match="gross wages are too small to split"):
        _events(payroll=payroll, rate=rate)


@pytest.mark.parametrize(
    "months",
    [
        pd.PeriodIndex([pd.Period("2026-06", freq="M"), pd.Period("2026-08", freq="M")]),
        MONTHS[::-1],
        MONTHS[:0],
        pd.period_range("2026-06", "2026-08", freq="Q"),
        pd.PeriodIndex([pd.NaT], freq="M"),
    ],
    ids=["gap", "reversed", "empty", "quarterly", "missing"],
)
def test_monthly_settlement_refuses_months_that_do_not_run_consecutively(months):
    # A skipped July would drop July's obligations and leave August's cash
    # against nothing, so the closing liability could go negative.
    with pytest.raises(ValueError, match="consecutively"):
        monthly_settlement(_events(), months)


@pytest.mark.parametrize(
    ("component", "due", "cash", "message"),
    [
        ("overtime", date(2026, 7, 7), date(2026, 7, 7), "unknown component"),
        ("payroll_tax", date(2026, 6, 29), date(2026, 7, 7), "falls due before it arises"),
        ("payroll_tax", date(2026, 7, 7), date(2026, 6, 29), "paid before it arises"),
    ],
)
def test_an_event_built_by_hand_keeps_the_same_rules(component, due, cash, message):
    with pytest.raises(ValueError, match=message):
        SettlementEvent(component, MONTHS[0], date(2026, 6, 30), due, cash, 100.0)


@pytest.mark.parametrize("amount", [-1.0, float("nan"), float("inf")])
def test_an_event_built_by_hand_needs_a_finite_amount_of_0_or_more(amount):
    with pytest.raises(ValueError, match="finite amount of 0 or more"):
        SettlementEvent("payroll_tax", MONTHS[0], date(2026, 6, 30),
                        date(2026, 7, 7), date(2026, 7, 7), amount)


@pytest.mark.parametrize("weeks", [0, -1, True, 1.5])
def test_the_weekly_window_needs_a_whole_number_of_weeks(weeks):
    # weeks=0 would silently return no payments at all.
    with pytest.raises(ValueError, match="whole number of weeks, 1 or more"):
        settlement_weekly_flows(_events(), date(2026, 6, 1), weeks=weeks)


def test_components_with_no_cost_need_no_rule():
    payroll = _payroll(workers_comp=[0.0, 0.0, 0.0])
    rules = {k: v for k, v in RULES.items() if k != "workers_comp"}
    assert not _of(_events(payroll=payroll, rules=rules), "workers_comp")


def test_large_multi_year_settlement_matches_boundary_roll_forward():
    months = pd.period_range("2020-01", periods=120, freq="M")
    first_day = months[0].start_time.date()
    last_day = months[-1].end_time.date()
    events = [
        # Opens before first month, paid in first month.
        SettlementEvent(
            "payg_withholding",
            months[0] - 1,
            date(2019, 12, 20),
            date(2020, 1, 21),
            date(2020, 1, 21),
            500.0,
        ),
        # Starts on last month, paid after horizon (remains in closing liability).
        SettlementEvent(
            "super_guarantee",
            months[-1],
            last_day,
            date(2030, 1, 15),
            date(2030, 1, 15),
            250.0,
        ),
    ]
    for i, month in enumerate(months):
        day = month.start_time.date()
        end = month.end_time.date()
        for j in range(14):
            events.append(
                SettlementEvent("net_wages", month, day, day, day, 100.0 + (i + j) % 5)
            )
        events.append(
            SettlementEvent("payroll_tax", month, end, end, end, 300.0)
        )
    table = monthly_settlement(events, months)
    assert len(table) == 120
    assert table.loc[months[0], "payg_withholding_cash"] == pytest.approx(500.0)
    assert table.loc[months[0], "payg_withholding_closing"] == pytest.approx(0.0)
    assert table.loc[months[-1], "super_guarantee_closing"] == pytest.approx(250.0)
    expected_first_net = sum(100.0 + (0 + j) % 5 for j in range(14))
    assert table.loc[months[0], "net_wages_cash"] == pytest.approx(expected_first_net)
    assert table.loc[months[0], "total_cash"] == pytest.approx(
        expected_first_net + 500.0 + 300.0
    )
    assert first_day == date(2020, 1, 1)
