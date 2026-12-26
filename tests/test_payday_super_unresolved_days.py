"""Payday Super due dates where the law does not settle which days are business days.

The fixture holds the due dates payday-super-checker 1.0.1 (the Rust release
`payday-super-checker/v1.0.1`, Windows x64 archive checked against its SHA256SUMS)
reported on 23 December 2026 for every weekday payday from 1 July 2026 to 30 June
2027. A cell with more than 1 date lists every possible due date, earliest first.
"""

import csv
import json
from datetime import date, timedelta
from pathlib import Path

import pandas as pd
import pytest
import yaml
from openpyxl import load_workbook

from pyfpa.au.payday_super import AuBusinessCalendar, payday_super_deadline
from pyfpa.au.super_guarantee import super_due_rule
from pyfpa.au.tax_cashflow import (
    PaydaySuperEntry,
    TaxOverlayInputs,
    build_tax_cashflow_overlay,
)
from pyfpa.cash13.schedules import (
    paid_before_opening_notes,
    parse_payroll_schedules,
    payroll_schedule_flows,
)
from pyfpa.cash13.schemas import Cash13Config
from pyfpa.io.reporting import forecast_to_excel
from tests.conftest import call_mcp_tool

FIXTURE = Path(__file__).parent / "fixtures/payday-super-due-dates-2026-27.csv"
PAYDAY = date(2026, 12, 18)
LOANS_NOT_DERIVED = (
    "Loan repayments and other unscheduled recurring costs are not derived: add them to the config before relying on "
    "the forecast."
)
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
        "schedule": "Staff", "payday": "2026-12-18", "amount": 750.0, "due_date": "2026-12-31",
        "later_possible_due_dates": ["2027-01-04", "2027-01-05"], "treated_as_paid_before_opening": False,
    }]
    assert paid_before_opening_notes(summary["unresolved_due_dates"], date(2026, 12, 28)) == []
    assert any(
        "Staff payday 2026-12-18 (due 2026-12-31, possibly 2027-01-04 or 2027-01-05)" in text for text in assumptions
    )

    _, settled, assumptions = payroll_schedule_flows(
        parse_payroll_schedules([staff | {"end_date": "2026-12-11"}]), date(2026, 12, 14), 2)
    assert settled["super_guarantee_total"] == 750 and settled["unresolved_due_dates"] == []
    assert not any("Unresolved super due dates" in text for text in assumptions)


@pytest.mark.parametrize("payday, lead, opening, note", [
    ("2026-12-18", 0, "2027-01-04",
     "Super treated as paid before opening: Staff payday 2026-12-18, 750.00 (due 2026-12-31, possibly 2027-01-04 or "
     "2027-01-05). This forecast leaves it out. If it is still unpaid on 2027-01-04, add it as a payment."),
    ("2026-10-23", 0, "2026-11-04",
     "Super treated as paid before opening: Staff payday 2026-10-23, 750.00 (due 2026-11-03, possibly 2026-11-04). "
     "This forecast leaves it out. If it is still unpaid on 2026-11-04, add it as a payment."),
    # The clearing-house lead puts cash before opening, though the due date is after it.
    ("2026-12-18", 2, "2026-12-30",
     "Super treated as paid before opening: Staff payday 2026-12-18, 750.00 (due 2026-12-31, possibly 2027-01-04 or "
     "2027-01-05). This forecast leaves it out. If it is still unpaid on 2026-12-30, add it as a payment."),
])
def test_super_left_out_at_opening_is_shown_in_every_output(tmp_path, run_cli, payday, lead, opening, note):
    (tmp_path / "balance.csv").write_text("Code,Account,Amount\n090,Bank,5000\n", encoding="utf-8")
    staff = {"name": "Staff", "net_wages": 0, "super_guarantee": 750, "cadence": "weekly", "first_payday": payday,
             "end_date": payday, "clearing_house_business_days": lead}
    day_before = (date.fromisoformat(opening) - timedelta(days=1)).isoformat()
    (tmp_path / "payroll.yaml").write_text(yaml.safe_dump([staff]), encoding="utf-8")
    assert run_cli("init", str(tmp_path)).returncode == 0

    derived = run_cli(
        "cash13-from-export", str(tmp_path), "--balance-sheet", str(tmp_path / "balance.csv"), "--bank-account", "090",
        "--window-start", opening, "--balance-sheet-date", day_before, "--payroll", str(tmp_path / "payroll.yaml"),
        "--out", str(tmp_path / "cash.yaml"))
    assert derived.returncode == 0, derived.stdout
    data = json.loads(derived.stdout)["data"]
    assert data["disbursements"]["total"] == 0
    assert note in data["assumptions"]
    [item] = data["payroll"]["unresolved_due_dates"]
    assert item["amount"] == 750 and item["treated_as_paid_before_opening"] is True

    missing = f"When derived from exports as at {day_before}: {LOANS_NOT_DERIVED}"
    built = run_cli("cash13", str(tmp_path), "--config", str(tmp_path / "cash.yaml"), "--out", str(tmp_path / "a.xlsx"))
    assert json.loads(built.stdout)["data"]["notes"] == [note, missing]
    assert [row[0] for row in load_workbook(tmp_path / "a.xlsx")["Notes"].values] == ["note", note, missing]

    briefing = run_cli(
        "cash13-briefing", str(tmp_path), "--config", str(tmp_path / "cash.yaml"), "--out", str(tmp_path / "a.html"))
    assert briefing.returncode == 0
    assert note in (tmp_path / "a.html").read_text(encoding="utf-8")

    export = {"balance_sheet": "balance.csv", "bank_accounts": ["090"], "window_start": opening,
              "balance_sheet_date": day_before, "payroll": [staff]}
    reply = call_mcp_tool(tmp_path, "cash13_workbook", {"config": "mcp.yaml", "out": "b.xlsx", "export": export})
    assert reply["structuredContent"]["notes"] == [note, missing]
    assert note in reply["structuredContent"]["derived"]["assumptions"]
    assert [row[0] for row in load_workbook(tmp_path / "b.xlsx")["Notes"].values] == ["note", note, missing]


def test_a_configuration_without_notes_stays_readable_by_older_versions():
    assert "notes" not in Cash13Config(opening_cash=1).model_dump()
    assert Cash13Config(opening_cash=1, notes=["Check"]).model_dump()["notes"] == ["Check"]


def test_workbook_notes_are_text(tmp_path):
    forecast_to_excel(pd.DataFrame({"ending_cash": [1.0]}), tmp_path / "a.xlsx", notes=["=1+1\x01"])
    cell = load_workbook(tmp_path / "a.xlsx")["Notes"]["A2"]
    assert (cell.value, cell.data_type) == ("=1+1 ", "s")


def test_the_tax_overlay_notes_the_later_dates():
    months = pd.Series([0.0, 0.0], index=pd.period_range("2026-12", periods=2, freq="M"))
    result = build_tax_cashflow_overlay(months, TaxOverlayInputs(payday_super=[PaydaySuperEntry(PAYDAY, 750)]))
    [row] = result.obligations
    assert row.cash_date == row.due_date == date(2026, 12, 31)
    assert row.notes.endswith(
        "This is the earliest possible due date. It could instead be 2027-01-04 or 2027-01-05, because the law "
        "does not settle whether every day counted is a business day."
    )
