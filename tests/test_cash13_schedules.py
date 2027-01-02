# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Tests for recurring payroll and loan schedules in 13-week cash forecasts."""

from datetime import date, datetime

import pytest
from pydantic import ValidationError

from pyfpa.au.payday_super import PaydaySuperKind
from pyfpa.cash13.schedules import (
    LoanSchedule,
    PayrollSchedule,
    load_loan_schedules,
    load_payroll_schedules,
    loan_schedule_flows,
    parse_loan_schedules,
    parse_payroll_schedules,
    payroll_schedule_flows,
    scheduled_dates,
)


def _payroll(**overrides: object) -> PayrollSchedule:
    base: dict[str, object] = {
        "name": "Weekly staff",
        "net_wages": 10000.0,
        "super_guarantee": 1500.0,
        "payg_withholding": 2500.0,
        "cadence": "weekly",
        "first_payday": date(2026, 10, 2),
    } | overrides
    return PayrollSchedule.model_validate(base)


def _loan(**overrides: object) -> LoanSchedule:
    base: dict[str, object] = {
        "name": "Equipment finance",
        "amount": 2500.0,
        "recurrence": "monthly",
        "first_payment_date": date(2026, 10, 15),
    } | overrides
    return LoanSchedule.model_validate(base)


@pytest.mark.parametrize(
    ("overrides", "match"),
    [
        ({"name": "   "}, "payroll name must not be empty"),
        ({"net_wages": True}, "net_wages must be a number"),
        ({"net_wages": -1}, "greater than or equal to 0"),
        ({"super_guarantee": "100"}, "super_guarantee must be a number"),
        ({"payg_withholding": False}, "payg_withholding must be a number"),
        ({"clearing_house_business_days": True}, "clearing_house_business_days must be a whole number"),
        ({"clearing_house_business_days": 1.5}, "clearing_house_business_days must be a whole number"),
        ({"first_payday": "02/10/2026"}, "first_payday must be a YYYY-MM-DD date"),
        ({"first_payday": datetime(2026, 10, 2, 9, 0)}, "first_payday must be a YYYY-MM-DD date"),
        ({"end_date": "2026-10-01"}, "end_date must be on or after first_payday"),
        ({"end_date": 20261001}, "end_date must be a YYYY-MM-DD date"),
        ({"extra_key": 1}, "Extra inputs are not permitted"),
        ({"payday_super_kind": "initial_contribution", "first_payday": date(2026, 6, 30), "end_date": date(2026, 6, 30)},
         "initial_contribution Payday Super applies only from 2026-07-01"),
        ({"payday_super_kind": "initial_contribution", "first_payday": date(2026, 7, 1), "end_date": None},
         "initial_contribution schedules must cover a single payday"),
        ({"payday_super_kind": "initial_contribution", "first_payday": date(2026, 7, 1), "end_date": date(2026, 8, 1)},
         "initial_contribution schedules must cover a single payday"),
    ],
)
def test_payroll_schedule_rejects_invalid_inputs(overrides, match):
    with pytest.raises(ValidationError, match=match):
        _payroll(**overrides)


@pytest.mark.parametrize(
    ("overrides", "match"),
    [
        ({"name": ""}, "loan name must not be empty"),
        ({"amount": 0}, "greater than 0"),
        ({"amount": True}, "amount must be a number"),
        ({"first_payment_date": "15/10/2026"}, "first_payment_date must be a YYYY-MM-DD date"),
        ({"end_date": "2026-10-14"}, "end_date must be on or after first_payment_date"),
        ({"end_date": "bad"}, "end_date must be a YYYY-MM-DD date"),
        ({"unknown": True}, "Extra inputs are not permitted"),
    ],
)
def test_loan_schedule_rejects_invalid_inputs(overrides, match):
    with pytest.raises(ValidationError, match=match):
        _loan(**overrides)


def test_parse_and_load_schedules_enforce_lists_and_unique_names(tmp_path):
    p = _payroll(end_date=None)
    assert parse_payroll_schedules([p]) == [p]
    with pytest.raises(ValueError, match="duplicate payroll schedule name 'Weekly staff'"):
        parse_payroll_schedules([p, p])
    with pytest.raises(ValidationError, match="net_wages"):
        parse_payroll_schedules([p, p, {}])

    loan = _loan(end_date=None)
    assert parse_loan_schedules([loan]) == [loan]
    with pytest.raises(ValueError, match="duplicate loan schedule name 'Equipment finance'"):
        parse_loan_schedules([loan, loan])

    bad = tmp_path / "bad.yaml"
    bad.write_text("name: not-a-list\n", encoding="utf-8")
    with pytest.raises(ValueError, match="payroll file must contain a YAML list"):
        load_payroll_schedules(bad)
    with pytest.raises(ValueError, match="loans file must contain a YAML list"):
        load_loan_schedules(bad)

    good_p = tmp_path / "payroll.yaml"
    good_p.write_text(
        "- name: Staff\n  net_wages: 5000\n  super_guarantee: 750\n  cadence: biweekly\n  first_payday: '2026-10-02'\n",
        encoding="utf-8",
    )
    loaded_p = load_payroll_schedules(good_p)
    assert len(loaded_p) == 1 and loaded_p[0].first_payday == date(2026, 10, 2)

    good_l = tmp_path / "loans.yaml"
    good_l.write_text(
        "- name: Vehicle\n  amount: 900\n  recurrence: monthly\n  first_payment_date: '2026-10-05'\n",
        encoding="utf-8",
    )
    loaded_l = load_loan_schedules(good_l)
    assert len(loaded_l) == 1 and loaded_l[0].first_payment_date == date(2026, 10, 5)


def test_scheduled_dates_handles_all_cadences_anchoring_and_boundaries():
    # Anchored monthly: 31 Jan -> 28 Feb, 31 Mar, 30 Apr (no drift to 28th).
    assert scheduled_dates(date(2026, 1, 31), "monthly", date(2026, 1, 1), date(2026, 5, 1)) == [
        date(2026, 1, 31),
        date(2026, 2, 28),
        date(2026, 3, 31),
        date(2026, 4, 30),
    ]
    # Anchored monthly jumping past an earlier start date in mid-month.
    assert scheduled_dates(date(2026, 1, 15), "monthly", date(2026, 3, 20), date(2026, 6, 1)) == [
        date(2026, 4, 15),
        date(2026, 5, 15),
    ]
    # Quarterly anchored to 31 Jan -> 30 Apr, 31 Jul, 31 Oct.
    assert scheduled_dates(date(2026, 1, 31), "quarterly", date(2026, 4, 1), date(2026, 11, 1)) == [
        date(2026, 4, 30),
        date(2026, 7, 31),
        date(2026, 10, 31),
    ]
    # Weekly and biweekly with pre-window first_date and inclusive end_date.
    assert scheduled_dates(date(2026, 9, 18), "weekly", date(2026, 10, 1), date(2026, 10, 16), end_date=date(2026, 10, 9)) == [
        date(2026, 10, 2),
        date(2026, 10, 9),
    ]
    assert scheduled_dates(date(2026, 9, 18), "biweekly", date(2026, 10, 1), date(2026, 10, 31)) == [
        date(2026, 10, 2),
        date(2026, 10, 16),
        date(2026, 10, 30),
    ]
    # Empty when end_date < start or first_date >= end_exclusive.
    assert scheduled_dates(date(2026, 10, 1), "weekly", date(2026, 11, 1), date(2026, 12, 1), end_date=date(2026, 10, 15)) == []
    assert scheduled_dates(date(2026, 12, 1), "monthly", date(2026, 11, 1), date(2026, 12, 1)) == []


def test_payroll_flows_require_withholder_for_paygw_and_refuse_large():
    with pytest.raises(ValueError, match="require paygw_withholder"):
        payroll_schedule_flows([_payroll()], date(2026, 10, 1), 4)
    with pytest.raises(ValueError, match="large withholders"):
        payroll_schedule_flows([_payroll()], date(2026, 10, 1), 4, paygw_withholder="large")  # type: ignore[arg-type]


def test_payroll_flows_wages_super_and_grouped_post_opening_paygw():
    # Two schedules: weekly starting 2020-01-03 (tests deep pre-window history without hitting
    # pre-2026 holiday error) and monthly with 0.10/0.20 cents for exact Decimal aggregation.
    weekly = _payroll(
        name="Ops",
        net_wages=1000.0,
        super_guarantee=150.0,
        payg_withholding=200.10,
        cadence="weekly",
        first_payday=date(2020, 1, 3),
        end_date=date(2026, 10, 16),
    )
    monthly = _payroll(
        name="Mgmt",
        net_wages=0.0,
        super_guarantee=0.0,
        payg_withholding=300.20,
        cadence="monthly",
        first_payday=date(2026, 10, 15),
    )
    # 8-week window from 2026-10-01 to 2026-11-26 (excludes 2026-11-26).
    # October medium PAYGW is due 2026-11-23 (21 Nov 2026 is Saturday -> Mon 23 Nov, week 8).
    # Pre-window payday 2026-09-25 has Payday Super due 2026-10-07 (7 business days after 25 Sep,
    # accounting for NSW/ACT/QLD/SA Labour Day on 5 Oct 2026) -> cash_initiation_date in week 1!
    flows, summary, assumptions = payroll_schedule_flows(
        [weekly, monthly], date(2026, 10, 1), 8, paygw_withholder="medium"
    )
    paygw_flows = [f for f in flows if f.name.startswith("PAYG withholding")]
    # October paydays in window: Ops on 2, 9, 16 Oct (3 * 200.10 = 600.30) + Mgmt on 15 Oct (300.20) = 900.50.
    # November payday (Mgmt on 15 Nov) is due 21 Dec -> outside 8-week window.
    assert summary["events"] == 11  # 3 wages, 4 super and 4 withholding payments.
    assert len(paygw_flows) == 1
    assert paygw_flows[0].name == "PAYG withholding (due 2026-11-23)"
    assert paygw_flows[0].amount == 900.5
    assert paygw_flows[0].start_week == 8
    # Pre-window payday 2026-09-25 super lands inside window; pre-window PAYGW is NOT generated.
    # Also test a payday on the last day of a 1-week window whose super due date lands after window_end.
    late_super = _payroll(
        name="EndOfWindow",
        net_wages=0.0,
        super_guarantee=100.0,
        payg_withholding=0.0,
        cadence="weekly",
        first_payday=date(2026, 10, 7),
        end_date=date(2026, 10, 7),
    )
    out_flows, out_summary, _ = payroll_schedule_flows([late_super], date(2026, 10, 1), 1)
    assert out_flows == [] and out_summary["super_guarantee_total"] == 0.0
    assert out_summary["events"] == 0
    super_names = [f.name for f in flows if "super guarantee" in f.name]
    assert any("payday 2026-09-25" in name for name in super_names)
    assert summary["statutory_breach_risk"] is False
    assert summary["net_wages_total"] == 3000.0
    assert summary["payg_withholding_total"] == 900.5
    assert any("pre-window PAYGW stays in opening liabilities" in text for text in assumptions)


def test_payroll_payday_super_transition_and_pre_window_quarterly_super():
    # Window starts 2026-07-01 (transition date).
    # Payday 2026-06-30 is under quarterly regime -> due 2026-07-28 (week 4).
    # Payday 2026-07-01 is under Payday Super (7 business days) -> due 2026-07-10 (week 2).
    pre_june = _payroll(
        name="JuneRun",
        net_wages=0.0,
        super_guarantee=500.0,
        payg_withholding=0.0,
        cadence="monthly",
        first_payday=date(2026, 6, 30),
        end_date=date(2026, 6, 30),
    )
    july_run = _payroll(
        name="JulyRun",
        net_wages=0.0,
        super_guarantee=600.0,
        payg_withholding=0.0,
        cadence="monthly",
        first_payday=date(2026, 7, 1),
        end_date=date(2026, 7, 1),
    )
    flows, summary, _ = payroll_schedule_flows([pre_june, july_run], date(2026, 7, 1), 6)
    assert [(f.name, f.start_week, f.amount) for f in flows] == [
        ("JuneRun super guarantee (payday 2026-06-30, due 2026-07-28)", 4, 500.0),
        ("JulyRun super guarantee (payday 2026-07-01, due 2026-07-10)", 2, 600.0),
    ]
    assert summary["super_guarantee_total"] == 1100.0

    # Also test Q3 2025-26 window (window_start <= 2026-04-28): pre-window payday on 2026-03-31 due 2026-04-28.
    q3_run = _payroll(
        name="MarchRun",
        net_wages=0.0,
        super_guarantee=400.0,
        payg_withholding=0.0,
        cadence="monthly",
        first_payday=date(2026, 3, 31),
        end_date=date(2026, 3, 31),
    )
    q3_flows, _, _ = payroll_schedule_flows([q3_run], date(2026, 4, 1), 5)
    assert [(f.name, f.start_week) for f in q3_flows] == [
        ("MarchRun super guarantee (payday 2026-03-31, due 2026-04-28)", 4),
    ]


def test_payroll_initial_contribution_and_statutory_breach_risk():
    # Initial contribution (20 business days): payday 2026-07-01 -> due 2026-07-29.
    # Test both window_start < payday_super_from and window_start >= payday_super_from.
    init_sched = _payroll(
        name="NewHire",
        net_wages=0.0,
        super_guarantee=300.0,
        payg_withholding=0.0,
        cadence="monthly",
        first_payday=date(2026, 7, 1),
        end_date=date(2026, 7, 1),
        payday_super_kind=PaydaySuperKind.INITIAL_CONTRIBUTION,
    )
    flows_early, _, _ = payroll_schedule_flows([init_sched], date(2026, 6, 15), 8)
    assert len(flows_early) == 1 and "due 2026-07-29" in flows_early[0].name

    flows_pre, _, _ = payroll_schedule_flows([init_sched], date(2026, 7, 20), 4)
    assert len(flows_pre) == 1 and flows_pre[0].start_week == 2

    # Clearing house > 7 business days triggers statutory_breach_risk and floors cash initiation at payday.
    breach = _payroll(
        name="SlowClearing",
        net_wages=0.0,
        super_guarantee=250.0,
        payg_withholding=0.0,
        cadence="monthly",
        first_payday=date(2026, 10, 1),
        end_date=date(2026, 10, 1),
        clearing_house_business_days=10,
    )
    flows_breach, summary_breach, assumptions_breach = payroll_schedule_flows([breach], date(2026, 10, 1), 4)
    assert flows_breach[0].start_week == 1
    assert summary_breach["statutory_breach_risk"] is True
    assert len(summary_breach["breach_risk_events"]) == 1
    assert any("Statutory breach risk:" in text for text in assumptions_breach)


def test_payroll_respects_super_guarantee_reviewed_until_horizon():
    # 2027-06-30 is inside super_guarantee.yaml reviewed_until; 2027-07-01 fails closed.
    ok = _payroll(
        name="June2027",
        net_wages=0.0,
        super_guarantee=100.0,
        payg_withholding=0.0,
        cadence="monthly",
        first_payday=date(2027, 6, 30),
        end_date=date(2027, 6, 30),
    )
    flows, _, _ = payroll_schedule_flows([ok], date(2027, 6, 1), 6)
    assert len(flows) == 1

    beyond = _payroll(
        name="July2027",
        net_wages=0.0,
        super_guarantee=100.0,
        payg_withholding=0.0,
        cadence="monthly",
        first_payday=date(2027, 7, 1),
        end_date=date(2027, 7, 1),
    )
    with pytest.raises(ValueError, match="verified only to 2027-06-30"):
        payroll_schedule_flows([beyond], date(2027, 7, 1), 4)


def test_loan_schedule_flows_all_recurrences_without_holiday_shifting():
    # 2026-10-05 is a public holiday in NSW/ACT/QLD/SA; loan stays on 2026-10-05 (week 1).
    loans = [
        _loan(name="HolidayLoan", amount=1000.0, recurrence="weekly", first_payment_date=date(2026, 10, 5), end_date=date(2026, 10, 12)),
        _loan(name="QuarterLoan", amount=3000.0, recurrence="quarterly", first_payment_date=date(2026, 7, 31)),
    ]
    flows, summary, sentence = loan_schedule_flows(loans, date(2026, 10, 1), 6)
    assert [(f.name, f.amount, f.start_week) for f in flows] == [
        ("HolidayLoan (2026-10-05)", 1000.0, 1),
        ("HolidayLoan (2026-10-12)", 1000.0, 2),
        ("QuarterLoan (2026-10-31)", 3000.0, 5),
    ]
    assert summary == {"schedules": 2, "count": 3, "total": 5000.0}
    assert "exclude only future scheduled loan instalments from aged payables" in sentence
    assert "retain any overdue pre-window instalments in aged payables" in sentence


def test_payroll_pre_review_2025_payday_omission_is_disclosed():
    # A 31 December 2025 payday under quarterly super would settle in January 2026,
    # but falls before public_holidays.yaml reviewed_from (2026-01-01) and is excluded with an explicit assumption.
    dec_2025 = _payroll(
        name="YearEndRun",
        net_wages=0.0,
        super_guarantee=800.0,
        payg_withholding=0.0,
        cadence="monthly",
        first_payday=date(2025, 12, 31),
        end_date=date(2026, 1, 31),
    )
    flows, summary, assumptions = payroll_schedule_flows([dec_2025], date(2026, 1, 1), 6)
    assert flows == []
    assert summary["super_guarantee_total"] == 0.0
    assert any("Pre-review super omission: paydays before 2026-01-01 for YearEndRun" in text for text in assumptions)


def test_schedules_are_immutable_against_post_construction_mutation():
    initial = _payroll(
        name="InitialStaff",
        net_wages=1000.0,
        super_guarantee=120.0,
        payg_withholding=0.0,
        cadence="weekly",
        first_payday=date(2026, 7, 1),
        end_date=date(2026, 7, 1),
        payday_super_kind="initial_contribution",
    )
    with pytest.raises(ValidationError, match="frozen"):
        initial.end_date = None
    loan = _loan(name="FixedLoan", amount=500.0, recurrence="monthly", first_payment_date=date(2026, 7, 15))
    with pytest.raises(ValidationError, match="frozen"):
        loan.amount = 0.0
