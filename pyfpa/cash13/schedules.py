# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Recurring payroll and loan schedules turned into dated 13-week cash flows.

Payroll schedules become dated ``SettlementEvent`` records using the statutory
Payday Super deadline (``pyfpa.au.payday_super``) and PAYG withholding due-date
rule (``pyfpa.au.paygw``) before mapping into one-off ``WeeklyFlow`` entries.
Pre-window paydays are included for super guarantee whenever their statutory
cash initiation date falls inside ``[window_start, window_end)``; forecast
PAYG withholding is generated only for paydays on or after ``window_start`` so
opening PAYGW liabilities are never double-counted.

Where the law does not settle a super due date, cash is planned for the earliest
possible date and the summary and assumptions list the later ones. A payday whose
earliest date has passed by opening is left out as already paid, and listed.

Loan schedules generate dated one-off ``WeeklyFlow`` entries in
``[window_start, window_end)`` anchored to ``first_payment_date`` without
public-holiday shifting.
"""

from __future__ import annotations

import calendar
import re
from collections.abc import Mapping, Sequence
from datetime import date, datetime, timedelta
from decimal import Decimal
from pathlib import Path
from typing import Any, Literal

import pandas as pd
import yaml
from pydantic import BaseModel, ConfigDict, Field, field_validator, model_validator

from pyfpa.au.gst import LodgmentChannel
from pyfpa.au.payday_super import (
    PAYDAY_SUPER_INITIAL_BUSINESS_DAYS,
    AuBusinessCalendar,
    PaydaySuperKind,
    payday_super_deadline,
)
from pyfpa.au.paygw import paygw_due_rule
from pyfpa.au.payroll_settlement import DueRule, SettlementEvent
from pyfpa.au.rates import load_public_holidays, load_super_guarantee_data
from pyfpa.au.super_guarantee import super_due_rule
from pyfpa.cash13.schemas import WeeklyFlow, non_empty_name, require_int, require_number

_STRICT = ConfigDict(extra="forbid", allow_inf_nan=False, frozen=True)
_ISO_DATE_RE = re.compile(r"\d{4}-\d{2}-\d{2}")


def _require_iso_date(value: object, label: str, *, allow_none: bool = False) -> date | None:
    if allow_none and value is None:
        return None
    if isinstance(value, date) and not isinstance(value, datetime):
        return value
    if isinstance(value, str):
        text = value.strip()
        if _ISO_DATE_RE.fullmatch(text):
            return date.fromisoformat(text)
    raise ValueError(f"{label} must be a YYYY-MM-DD date")


def _add_months(anchor: date, months: int) -> date:
    """Return ``anchor`` shifted by ``months``, clamped to the target month's last day."""
    index = anchor.month - 1 + months
    year, month = anchor.year + index // 12, index % 12 + 1
    return date(year, month, min(anchor.day, calendar.monthrange(year, month)[1]))


class PayrollSchedule(BaseModel):
    """One recurring payroll group with per-payday dollar amounts."""

    model_config = _STRICT

    name: str
    net_wages: float = Field(ge=0)
    super_guarantee: float = Field(ge=0)
    payg_withholding: float = Field(default=0.0, ge=0)
    cadence: Literal["weekly", "biweekly", "monthly"]
    first_payday: date
    end_date: date | None = None
    clearing_house_business_days: int = Field(default=0, ge=0)
    payday_super_kind: PaydaySuperKind = PaydaySuperKind.USUAL

    @field_validator("name")
    @classmethod
    def _name_not_empty(cls, value: str) -> str:
        return non_empty_name(value, "payroll")

    @field_validator("net_wages", mode="before")
    @classmethod
    def _net_wages_number(cls, value: object) -> object:
        return require_number(value, "net_wages")

    @field_validator("super_guarantee", mode="before")
    @classmethod
    def _super_number(cls, value: object) -> object:
        return require_number(value, "super_guarantee")

    @field_validator("payg_withholding", mode="before")
    @classmethod
    def _paygw_number(cls, value: object) -> object:
        return require_number(value, "payg_withholding")

    @field_validator("clearing_house_business_days", mode="before")
    @classmethod
    def _clearing_days_int(cls, value: object) -> object:
        return require_int(value, "clearing_house_business_days")

    @field_validator("first_payday", mode="before")
    @classmethod
    def _first_payday_date(cls, value: object) -> object:
        return _require_iso_date(value, "first_payday")

    @field_validator("end_date", mode="before")
    @classmethod
    def _end_date_value(cls, value: object) -> object:
        return _require_iso_date(value, "end_date", allow_none=True)

    @model_validator(mode="after")
    def _end_after_first(self) -> PayrollSchedule:
        if self.end_date is not None and self.end_date < self.first_payday:
            raise ValueError("end_date must be on or after first_payday")
        if self.payday_super_kind is PaydaySuperKind.INITIAL_CONTRIBUTION:
            payday_super_from: date = load_super_guarantee_data()["payday_super_from"]
            if self.first_payday < payday_super_from:
                raise ValueError(
                    f"initial_contribution Payday Super applies only from {payday_super_from.isoformat()}"
                )
            if self.end_date is None or self.end_date != self.first_payday:
                raise ValueError(
                    "initial_contribution schedules must cover a single payday (set end_date equal to first_payday)"
                )
        return self


class LoanSchedule(BaseModel):
    """One recurring loan repayment schedule with a positive per-payment amount."""

    model_config = _STRICT

    name: str
    amount: float = Field(gt=0)
    recurrence: Literal["weekly", "biweekly", "monthly", "quarterly"]
    first_payment_date: date
    end_date: date | None = None

    @field_validator("name")
    @classmethod
    def _name_not_empty(cls, value: str) -> str:
        return non_empty_name(value, "loan")

    @field_validator("amount", mode="before")
    @classmethod
    def _amount_number(cls, value: object) -> object:
        return require_number(value, "amount")

    @field_validator("first_payment_date", mode="before")
    @classmethod
    def _first_payment_date_value(cls, value: object) -> object:
        return _require_iso_date(value, "first_payment_date")

    @field_validator("end_date", mode="before")
    @classmethod
    def _end_date_value(cls, value: object) -> object:
        return _require_iso_date(value, "end_date", allow_none=True)

    @model_validator(mode="after")
    def _end_after_first(self) -> LoanSchedule:
        if self.end_date is not None and self.end_date < self.first_payment_date:
            raise ValueError("end_date must be on or after first_payment_date")
        return self


def _require_unique_names(names: Sequence[str], label: str) -> None:
    seen: set[str] = set()
    for name in names:
        if name in seen:
            raise ValueError(f"duplicate {label} schedule name {name!r}")
        seen.add(name)


def parse_payroll_schedules(
    items: Sequence[PayrollSchedule | Mapping[str, Any]],
) -> list[PayrollSchedule]:
    """Validate a sequence of payroll schedule objects and enforce unique names."""
    schedules = [
        item if isinstance(item, PayrollSchedule) else PayrollSchedule.model_validate(item)
        for item in items
    ]
    _require_unique_names([schedule.name for schedule in schedules], "payroll")
    return schedules


def parse_loan_schedules(
    items: Sequence[LoanSchedule | Mapping[str, Any]],
) -> list[LoanSchedule]:
    """Validate a sequence of loan schedule objects and enforce unique names."""
    schedules = [
        item if isinstance(item, LoanSchedule) else LoanSchedule.model_validate(item)
        for item in items
    ]
    _require_unique_names([schedule.name for schedule in schedules], "loan")
    return schedules


def _load_yaml_list(path: str | Path, label: str) -> list[Any]:
    loaded = yaml.safe_load(Path(path).read_text(encoding="utf-8"))
    if not isinstance(loaded, list):
        raise ValueError(f"{label} file must contain a YAML list of schedules")
    return loaded


def load_payroll_schedules(path: str | Path) -> list[PayrollSchedule]:
    """Load and validate a YAML list of payroll schedules."""
    return parse_payroll_schedules(_load_yaml_list(path, "payroll"))


def load_loan_schedules(path: str | Path) -> list[LoanSchedule]:
    """Load and validate a YAML list of loan schedules."""
    return parse_loan_schedules(_load_yaml_list(path, "loans"))


def scheduled_dates(
    first_date: date,
    cadence: Literal["weekly", "biweekly", "monthly", "quarterly"],
    start: date,
    end_exclusive: date,
    *,
    end_date: date | None = None,
) -> list[date]:
    """All occurrence dates in ``[start, end_exclusive)`` bounded by ``first_date`` and inclusive ``end_date``."""
    last_day = end_exclusive - timedelta(days=1)
    limit = min(last_day, end_date) if end_date is not None else last_day
    lower = max(first_date, start)
    if limit < lower:
        return []
    dates: list[date] = []
    if cadence in ("weekly", "biweekly"):
        step = 7 if cadence == "weekly" else 14
        steps = ((lower - first_date).days + step - 1) // step
        current = first_date + timedelta(days=steps * step)
        while current <= limit:
            dates.append(current)
            current += timedelta(days=step)
        return dates
    step_months = 1 if cadence == "monthly" else 3
    months_before = (lower.year - first_date.year) * 12 + lower.month - first_date.month
    count = max(0, months_before // step_months)
    while True:
        occurrence = _add_months(first_date, count * step_months)
        if occurrence > limit:
            break
        if occurrence >= lower:
            dates.append(occurrence)
        count += 1
    return dates


def _super_payday_lower_bound(
    window_start: date,
    kind: PaydaySuperKind,
    cal: AuBusinessCalendar,
) -> date:
    """Earliest payday that could still have an in-window super date on any reading of the unresolved days."""
    unresolved_days = len(load_super_guarantee_data()["unresolved_business_days"])
    sg_data = load_super_guarantee_data()
    payday_super_from: date = sg_data["payday_super_from"]
    reviewed_from: date = load_public_holidays()["reviewed_from"]
    if kind is PaydaySuperKind.INITIAL_CONTRIBUTION:
        if window_start < payday_super_from:
            return payday_super_from
        return max(
            payday_super_from,
            cal.subtract_business_days(window_start, PAYDAY_SUPER_INITIAL_BUSINESS_DAYS + unresolved_days),
        )
    last_quarterly_due = super_due_rule(cal)(payday_super_from - timedelta(days=1))
    if window_start > last_quarterly_due:
        usual_days = int(sg_data["usual_period_business_days"])
        return max(payday_super_from, cal.subtract_business_days(window_start, usual_days + unresolved_days))
    candidate = reviewed_from
    while super_due_rule(cal)(candidate) < window_start:
        candidate = _add_months(candidate, 3)
    return candidate


def _resolve_paygw_rule(
    schedules: Sequence[PayrollSchedule],
    paygw_withholder: Literal["small", "medium"] | None,
    deferred_bas_payer: bool,
    lodgment_channel: LodgmentChannel | str,
    december_agent_date: bool,
) -> DueRule | None:
    if not any(schedule.payg_withholding > 0 for schedule in schedules):
        return None
    if paygw_withholder is None:
        raise ValueError(
            "payroll schedules with payg_withholding > 0 require paygw_withholder ('small' or 'medium')"
        )
    return paygw_due_rule(
        paygw_withholder,
        deferred_bas_payer=deferred_bas_payer,
        channel=lodgment_channel,
        december_agent_date=december_agent_date,
    )


def _net_wages_flows(
    schedule: PayrollSchedule,
    in_window_paydays: Sequence[date],
    window_start: date,
) -> tuple[list[SettlementEvent], list[WeeklyFlow], Decimal]:
    events: list[SettlementEvent] = []
    flows: list[WeeklyFlow] = []
    total = Decimal(0)
    for payday in in_window_paydays:
        events.append(
            SettlementEvent("net_wages", pd.Period(payday, freq="M"), payday, payday, payday, schedule.net_wages)
        )
        total += Decimal(str(schedule.net_wages))
        flows.append(
            WeeklyFlow(
                name=f"{schedule.name} net wages ({payday.isoformat()})",
                amount=schedule.net_wages,
                start_week=(payday - window_start).days // 7 + 1,
            )
        )
    return events, flows, total


def _super_flows(
    schedule: PayrollSchedule,
    window_start: date,
    window_end: date,
    cal: AuBusinessCalendar,
) -> tuple[list[SettlementEvent], list[WeeklyFlow], Decimal, list[dict[str, str]], list[dict[str, Any]], bool]:
    lower = _super_payday_lower_bound(window_start, schedule.payday_super_kind, cal)
    reviewed_from: date = load_public_holidays()["reviewed_from"]
    clamped_pre_review = lower == reviewed_from and schedule.first_payday < reviewed_from
    super_paydays = scheduled_dates(
        schedule.first_payday, schedule.cadence, lower, window_end, end_date=schedule.end_date
    )
    events: list[SettlementEvent] = []
    flows: list[WeeklyFlow] = []
    total = Decimal(0)
    breach_risks: list[dict[str, str]] = []
    unresolved: list[dict[str, Any]] = []
    for payday in super_paydays:
        deadline = payday_super_deadline(
            payday,
            kind=schedule.payday_super_kind,
            clearing_house_business_days=schedule.clearing_house_business_days,
            calendar=cal,
        )
        later = deadline.later_possible_due_dates
        paid_before_opening = deadline.cash_initiation_date < window_start
        if later and later[-1] >= window_start and deadline.cash_initiation_date < window_end:
            unresolved.append({
                "schedule": schedule.name, "payday": payday.isoformat(), "amount": schedule.super_guarantee,
                "due_date": deadline.due_date.isoformat(),
                "later_possible_due_dates": [day.isoformat() for day in later],
                "treated_as_paid_before_opening": paid_before_opening,
            })
        if paid_before_opening or deadline.cash_initiation_date >= window_end:
            continue
        events.append(SettlementEvent(
            "super_guarantee", pd.Period(payday, freq="M"), payday,
            deadline.due_date, deadline.cash_initiation_date, schedule.super_guarantee,
        ))
        total += Decimal(str(schedule.super_guarantee))
        if deadline.statutory_breach_risk:
            breach_risks.append({
                "schedule": schedule.name, "payday": payday.isoformat(),
                "due_date": deadline.due_date.isoformat(), "expected_receipt_date": str(deadline.expected_receipt_date),
            })
        flows.append(WeeklyFlow(
            name=f"{schedule.name} super guarantee (payday {payday.isoformat()}, due {deadline.due_date.isoformat()})",
            amount=schedule.super_guarantee,
            start_week=(deadline.cash_initiation_date - window_start).days // 7 + 1,
        ))
    return events, flows, total, breach_risks, unresolved, clamped_pre_review


def _paygw_events(
    schedule: PayrollSchedule,
    in_window_paydays: Sequence[date],
    window_start: date,
    window_end: date,
    paygw_rule: DueRule,
    paygw_by_due: dict[date, Decimal],
) -> list[SettlementEvent]:
    events: list[SettlementEvent] = []
    for payday in in_window_paydays:
        due = paygw_rule(payday)
        if window_start <= due < window_end:
            events.append(
                SettlementEvent("payg_withholding", pd.Period(payday, freq="M"), payday, due, due, schedule.payg_withholding)
            )
            paygw_by_due[due] = paygw_by_due.get(due, Decimal(0)) + Decimal(str(schedule.payg_withholding))
    return events


def _payroll_assumptions(
    schedule_count: int,
    net_wages_total: Decimal,
    super_total: Decimal,
    paygw_total: Decimal,
    breach_risks: Sequence[Mapping[str, str]],
    unresolved: Sequence[Mapping[str, Any]],
    pre_review_omitted: Sequence[str],
) -> list[str]:
    assumptions = [
        (
            f"Scheduled payroll ({schedule_count} schedule(s)): net wages {net_wages_total:.2f}, "
            f"super guarantee {super_total:.2f} (dated by statutory deadline and clearing-house lead days; "
            "pre-window scheduled super contributions landing in the forecast window should not also appear in aged "
            f"payables) and post-opening PAYG withholding {paygw_total:.2f} (grouped by statutory due date; "
            "pre-window PAYGW stays in opening liabilities). Paydays are used as supplied without public-holiday shifting."
        )
    ]
    if breach_risks:
        affected = ", ".join(
            f"{item['schedule']} payday {item['payday']} (due {item['due_date']})" for item in breach_risks
        )
        assumptions.append(
            f"Statutory breach risk: clearing_house_business_days exceeds the available Payday Super period for "
            f"{affected}; cash initiation is floored at payday, so fund receipt is expected after the due date shown."
        )
    planned = [item for item in unresolved if not item["treated_as_paid_before_opening"]]
    if planned:
        affected = ", ".join(
            f"{item['schedule']} payday {item['payday']} (due {item['due_date']}, "
            f"possibly {' or '.join(item['later_possible_due_dates'])})" for item in planned
        )
        assumptions.append(
            "Unresolved super due dates: the law does not settle whether every day counted is a business day, so "
            f"cash is planned for the earliest possible due date of {affected}."
        )
    if pre_review_omitted:
        reviewed_from: date = load_public_holidays()["reviewed_from"]
        assumptions.append(
            f"Pre-review super omission: paydays before {reviewed_from.isoformat()} for "
            f"{', '.join(pre_review_omitted)} fall outside the public_holidays.yaml review window and are excluded "
            "even if quarterly super settles inside the forecast."
        )
    return assumptions


def paid_before_opening_notes(unresolved: Sequence[Mapping[str, Any]], window_start: date) -> list[str]:
    """A sentence for each super payment left out as already paid, though the law may give it a later due date."""
    return [
        f"Super treated as paid before opening: {item['schedule']} payday {item['payday']}, "
        f"{Decimal(str(item['amount'])):.2f} (due {item['due_date']}, possibly "
        f"{' or '.join(item['later_possible_due_dates'])}). This forecast leaves it out. "
        f"If it is still unpaid on {window_start.isoformat()}, add it as a payment."
        for item in unresolved if item["treated_as_paid_before_opening"]
    ]


def _paygw_disbursements(paygw_by_due: Mapping[date, Decimal], window_start: date) -> tuple[list[WeeklyFlow], Decimal]:
    flows: list[WeeklyFlow] = []
    total = Decimal(0)
    for due, amount in sorted(paygw_by_due.items()):
        total += amount
        flows.append(
            WeeklyFlow(name=f"PAYG withholding (due {due.isoformat()})", amount=float(amount), start_week=(due - window_start).days // 7 + 1)
        )
    return flows, total


def payroll_schedule_flows(
    schedules: Sequence[PayrollSchedule],
    window_start: date,
    weeks: int,
    *,
    paygw_withholder: Literal["small", "medium"] | None = None,
    deferred_bas_payer: bool = False,
    lodgment_channel: LodgmentChannel | str = LodgmentChannel.ORIGINAL,
    december_agent_date: bool = False,
) -> tuple[list[WeeklyFlow], dict[str, Any], list[str]]:
    """Turn payroll schedules into dated settlement events and 13-week disbursement flows."""
    window_end = window_start + timedelta(days=weeks * 7)
    paygw_rule = _resolve_paygw_rule(schedules, paygw_withholder, deferred_bas_payer, lodgment_channel, december_agent_date)
    cal = AuBusinessCalendar()
    flows: list[WeeklyFlow] = []
    events: list[SettlementEvent] = []
    paygw_by_due: dict[date, Decimal] = {}
    net_wages_total, super_total = Decimal(0), Decimal(0)
    breach_risks: list[dict[str, str]] = []
    unresolved: list[dict[str, Any]] = []
    pre_review_omitted: list[str] = []
    for schedule in schedules:
        in_window = scheduled_dates(schedule.first_payday, schedule.cadence, window_start, window_end, end_date=schedule.end_date)
        if schedule.net_wages > 0:
            w_events, w_flows, w_total = _net_wages_flows(schedule, in_window, window_start)
            events.extend(w_events)
            flows.extend(w_flows)
            net_wages_total += w_total
        if schedule.super_guarantee > 0:
            s_events, s_flows, s_total, s_risks, s_unresolved, clamped = _super_flows(schedule, window_start, window_end, cal)
            events.extend(s_events)
            flows.extend(s_flows)
            super_total += s_total
            breach_risks.extend(s_risks)
            unresolved.extend(s_unresolved)
            if clamped:
                pre_review_omitted.append(schedule.name)
        if schedule.payg_withholding > 0 and paygw_rule is not None:
            events.extend(_paygw_events(schedule, in_window, window_start, window_end, paygw_rule, paygw_by_due))
    paygw_flows, paygw_total = _paygw_disbursements(paygw_by_due, window_start)
    flows.extend(paygw_flows)
    assumptions = _payroll_assumptions(
        len(schedules), net_wages_total, super_total, paygw_total, breach_risks, unresolved, pre_review_omitted)
    assumptions += paid_before_opening_notes(unresolved, window_start)
    return flows, {
        "schedules": len(schedules), "events": len(events), "net_wages_total": float(net_wages_total),
        "super_guarantee_total": float(super_total), "payg_withholding_total": float(paygw_total),
        "statutory_breach_risk": bool(breach_risks), "breach_risk_events": breach_risks,
        "unresolved_due_dates": unresolved,
    }, assumptions


def loan_schedule_flows(
    schedules: Sequence[LoanSchedule],
    window_start: date,
    weeks: int,
) -> tuple[list[WeeklyFlow], dict[str, Any], str]:
    """Turn loan repayment schedules into dated one-off 13-week disbursement flows."""
    window_end = window_start + timedelta(days=weeks * 7)
    flows: list[WeeklyFlow] = []
    total = Decimal(0)
    for schedule in schedules:
        dates = scheduled_dates(
            schedule.first_payment_date, schedule.recurrence, window_start, window_end, end_date=schedule.end_date
        )
        for payment_date in dates:
            total += Decimal(str(schedule.amount))
            flows.append(
                WeeklyFlow(
                    name=f"{schedule.name} ({payment_date.isoformat()})",
                    amount=schedule.amount,
                    start_week=(payment_date - window_start).days // 7 + 1,
                )
            )
    sentence = (
        f"Scheduled loan repayments ({len(schedules)} schedule(s), {len(flows)} payment(s) totalling {total:.2f}) "
        "are placed on their stated dates without public-holiday shifting; exclude only future scheduled loan "
        "instalments from aged payables and retain any overdue pre-window instalments in aged payables."
    )
    summary = {"schedules": len(schedules), "count": len(flows), "total": float(total)}
    return flows, summary, sentence
