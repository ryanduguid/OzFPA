"""Payday Super due dates where the law does not settle which days are business days.

The fixture holds the due dates payday-super-checker 1.0.1 (the Rust release
`payday-super-checker/v1.0.1`, Windows x64 archive checked against its SHA256SUMS)
reported on 23 December 2026 for every weekday payday from 1 July 2026 to 30 June
2027. A cell with more than 1 date lists every possible due date, earliest first.
"""

import csv
from datetime import date, timedelta
from pathlib import Path

import pandas as pd
import pytest

from pyfpa.au.payday_super import AuBusinessCalendar, payday_super_deadline
from pyfpa.au.super_guarantee import super_due_rule
from pyfpa.au.tax_cashflow import (
    PaydaySuperEntry,
    TaxOverlayInputs,
    build_tax_cashflow_overlay,
)
from pyfpa.cash13.schedules import parse_payroll_schedules, payroll_schedule_flows

FIXTURE = Path(__file__).parent / "fixtures/payday-super-due-dates-2026-27.csv"
PAYDAY = date(2026, 12, 18)
LATER = (date(2027, 1, 4), date(2027, 1, 5))


@pytest.mark.parametrize("kind", ["usual", "initial_contribution"])
def test_every_2026_27_weekday_payday_matches_the_payday_checker(kind):
    with FIXTURE.open(encoding="utf-8", newline="") as handle:
        rows = list(csv.DictReader(handle))
    assert len(rows) == 261
    for row in rows:
        due, *later = map(date.fromisoformat, row[kind].split())
        deadline = payday_super_deadline(date.fromisoformat(row["payday"]), kind=kind)
        assert (deadline.due_date, deadline.later_possible_due_dates) == (due, tuple(later)), row["payday"]
        assert deadline.cash_initiation_date == due


def test_cash_is_planned_for_the_earliest_date_and_the_later_dates_are_shown():
    deadline = payday_super_deadline(PAYDAY, clearing_house_business_days=2)
    assert deadline.due_date == deadline.expected_receipt_date == date(2026, 12, 31)
    assert deadline.cash_initiation_date == date(2026, 12, 29)
    assert deadline.later_possible_due_dates == LATER
    assert deadline.statutory_breach_risk is False
    assert super_due_rule(AuBusinessCalendar())(PAYDAY) == date(2026, 12, 31)


def test_a_supplied_calendar_settles_every_day():
    class Weekdays:
        def add_business_days(self, day, count):
            while count:
                day += timedelta(days=1)
                count -= day.weekday() < 5
            return day

        def check_horizon(self, day):
            return None

    deadline = payday_super_deadline(PAYDAY, calendar=Weekdays())
    assert deadline.due_date == date(2026, 12, 29)
    assert deadline.later_possible_due_dates == ()


def test_the_weekly_forecast_reports_the_later_dates():
    staff = {"name": "Staff", "net_wages": 0, "super_guarantee": 750, "cadence": "weekly",
             "first_payday": "2026-12-11", "end_date": "2026-12-18"}
    flows, summary, assumptions = payroll_schedule_flows(parse_payroll_schedules([staff]), date(2026, 12, 28), 2)
    assert [(flow.name, flow.start_week) for flow in flows] == [
        ("Staff super guarantee (payday 2026-12-18, due 2026-12-31)", 1),
    ]
    assert summary["unresolved_due_dates"] == [{
        "schedule": "Staff", "payday": "2026-12-18", "due_date": "2026-12-31",
        "later_possible_due_dates": ["2027-01-04", "2027-01-05"],
    }]
    assert any(
        "Staff payday 2026-12-18 (due 2026-12-31, possibly 2027-01-04 or 2027-01-05)" in text for text in assumptions
    )

    _, settled, assumptions = payroll_schedule_flows(
        parse_payroll_schedules([staff | {"end_date": "2026-12-11"}]), date(2026, 12, 14), 2)
    assert settled["super_guarantee_total"] == 750 and settled["unresolved_due_dates"] == []
    assert not any("Unresolved super due dates" in text for text in assumptions)


def test_the_tax_overlay_notes_the_later_dates():
    months = pd.Series([0.0, 0.0], index=pd.period_range("2026-12", periods=2, freq="M"))
    result = build_tax_cashflow_overlay(months, TaxOverlayInputs(payday_super=[PaydaySuperEntry(PAYDAY, 750)]))
    [row] = result.obligations
    assert row.cash_date == row.due_date == date(2026, 12, 31)
    assert row.notes.endswith(
        "This is the earliest possible due date. It could instead be 2027-01-04 or 2027-01-05, because the law "
        "does not settle whether every day counted is a business day."
    )
