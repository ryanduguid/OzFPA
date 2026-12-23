# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Payday Super deadlines and Australian whole-of-state business-day calendar.

From 1 July 2026, Payday Super requires super guarantee contributions to be
received by the employee's super fund with sufficient allocation information
within 7 business days after payday (20 business days for an initial
contribution for a new employee or new complying fund), excluding weekends and
public holidays applying across the whole of any Australian state or territory
(Superannuation Guarantee (Administration) Act 1992, s 6(1)).

The law does not settle whether 4 weekdays in 2026 are business days
(``unresolved_business_days`` in ``super_guarantee.yaml``). A deadline whose
period includes one uses the earliest possible date, so cash is never planned
late, and lists the later possible dates.

A rejected or returned payment does not satisfy the statutory receipt
requirement and does not extend the statutory due date.
"""

from __future__ import annotations

from dataclasses import dataclass
from datetime import date, timedelta
from enum import Enum

from pyfpa.au.rates import (
    load_public_holidays,
    load_super_guarantee_data,
    require_dates_reviewed,
    require_holidays_reviewed,
)
from pyfpa.au.super_guarantee import BusinessCalendar, super_due_rule

PAYDAY_SUPER_INITIAL_BUSINESS_DAYS = 20
PAYDAY_SUPER_RECEIPT_REQUIREMENT = "fund_receipt_with_allocation_info"

_ATO_PAYDAY_SUPER_URL = (
    "https://www.ato.gov.au/businesses-and-organisations/super-for-employers/"
    "paying-super-on-payday/payment-deadlines-for-payday-super"
)
_ATO_QUARTERLY_SUPER_URL = (
    "https://www.ato.gov.au/businesses-and-organisations/super-for-employers/"
    "quarterly-super-to-30-june-2026/paying-super-contributions/super-payment-due-dates"
)


class PaydaySuperKind(str, Enum):
    """Statutory Payday Super period classification from 1 July 2026."""

    USUAL = "usual"
    INITIAL_CONTRIBUTION = "initial_contribution"


def _require_non_negative_int(value: int, name: str) -> None:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise ValueError(f"{name} must be a whole number of 0 or more")


class AuBusinessCalendar:
    """Australian business-day calendar for super, backed by ``public_holidays.yaml``.

    Excludes weekends and any public holiday applying across the whole of any
    Australian state or territory (ITAA 1997 s 995-1; SGAA 1992 s 6(1)).
    Counts the days in ``unresolved_business_days`` as business days, which gives
    the earliest date super can fall due. ATO lodgment dates do not use this calendar.
    Fails closed when a queried day falls outside the verified holiday span.
    """

    def __init__(self) -> None:
        raw = load_public_holidays()
        self._reviewed_from: date = raw["reviewed_from"]
        self._reviewed_until: date = raw["reviewed_until"]
        self._unresolved = frozenset(load_super_guarantee_data()["unresolved_business_days"])
        self._holidays = frozenset(raw["holidays"]) - self._unresolved

    def is_business_day(self, day: date) -> bool:
        """Return True when ``day`` is a national Australian business day."""
        require_holidays_reviewed(day)
        return day.weekday() < 5 and day not in self._holidays

    def add_business_days(self, d: date, n: int) -> date:
        """Return the ``n``-th business day after ``d``, not counting ``d``."""
        _require_non_negative_int(n, "n")
        current = d
        remaining = n
        while remaining > 0:
            current += timedelta(days=1)
            if self.is_business_day(current):
                remaining -= 1
        require_holidays_reviewed(current)
        return current

    def _possible_due_dates(self, payday: date, n: int) -> tuple[date, ...]:
        """Every date the ``n``-th business day after ``payday`` could be, earliest first."""
        dates = []
        current = payday
        remaining = {n}  # Business days still to count, under each reading of the unresolved days.
        while remaining:
            current += timedelta(days=1)
            if not self.is_business_day(current):
                continue
            counted = {days - 1 for days in remaining}
            if 0 in counted:
                dates.append(current)
            remaining = (counted | remaining if current in self._unresolved else counted) - {0}
        return tuple(dates)

    def subtract_business_days(self, d: date, n: int) -> date:
        """Return the ``n``-th business day before ``d``, not counting ``d``."""
        _require_non_negative_int(n, "n")
        current = d
        remaining = n
        while remaining > 0:
            current -= timedelta(days=1)
            if self.is_business_day(current):
                remaining -= 1
        require_holidays_reviewed(current)
        return current

    def check_horizon(self, d: date) -> str | None:
        """Return a message when ``d`` falls outside verified holiday coverage."""
        if d < self._reviewed_from or d > self._reviewed_until:
            return (
                f"{d.isoformat()} falls outside public_holidays.yaml coverage "
                f"({self._reviewed_from.isoformat()} to {self._reviewed_until.isoformat()})"
            )
        return None


@dataclass(frozen=True)
class PaydaySuperDeadline:
    """Statutory super guarantee fund-receipt deadline and payment timing.

    ``due_date`` is the earliest date the law could require, and the cash and
    breach fields follow it. ``later_possible_due_dates`` is empty when the law
    settles the date or the caller supplied the calendar.
    """

    payday: date
    kind: PaydaySuperKind
    due_date: date
    cash_initiation_date: date
    business_days: int
    receipt_requirement: str
    rejected_payment: bool
    returned_on: date | None
    resubmitted_on: date | None
    expected_receipt_date: date | None
    statutory_breach_risk: bool
    as_at: date
    source_citation: str
    source_url: str
    later_possible_due_dates: tuple[date, ...] = ()


def _validate_payday_super_inputs(
    payday: date,
    clearing_house_business_days: int,
    rejected_payment: bool,
    returned_on: date | None,
    resubmitted_on: date | None,
) -> None:
    _require_non_negative_int(clearing_house_business_days, "clearing_house_business_days")
    if not rejected_payment and (returned_on is not None or resubmitted_on is not None):
        raise ValueError("returned_on and resubmitted_on require rejected_payment=True")
    if returned_on is not None and returned_on < payday:
        raise ValueError("returned_on cannot precede payday")
    if resubmitted_on is not None and resubmitted_on < (returned_on or payday):
        raise ValueError("resubmitted_on cannot precede returned_on or payday")


def _resolve_super_due(
    payday: date,
    kind: PaydaySuperKind,
    cal: BusinessCalendar,
) -> tuple[date, int, date, str, str]:
    require_dates_reviewed("super_guarantee.yaml", payday)
    data = load_super_guarantee_data()
    payday_super_from: date = data["payday_super_from"]
    reviewed_until: date = data["reviewed_until"]
    if payday >= payday_super_from:
        if kind is PaydaySuperKind.USUAL:
            due = super_due_rule(cal)(payday)
            business_days = int(data["usual_period_business_days"])
        else:
            due = cal.add_business_days(payday, PAYDAY_SUPER_INITIAL_BUSINESS_DAYS)
            problem = cal.check_horizon(due)
            if problem:
                raise ValueError(problem)
            business_days = PAYDAY_SUPER_INITIAL_BUSINESS_DAYS
        citation = (
            "Superannuation Guarantee (Administration) Act 1992 s 6(1) (Payday Super); "
            "fund receipt with sufficient allocation information"
        )
        return due, business_days, reviewed_until, citation, _ATO_PAYDAY_SUPER_URL
    if kind is PaydaySuperKind.INITIAL_CONTRIBUTION:
        raise ValueError(
            "initial_contribution 20-business-day period applies only from 1 July 2026 under Payday Super"
        )
    due = super_due_rule(cal)(payday)
    citation = "Superannuation Guarantee (Administration) Act 1992 s 23 & s 46 (quarterly regime)"
    return due, 0, reviewed_until, citation, _ATO_QUARTERLY_SUPER_URL


def _resolve_expected_receipt(
    due: date,
    cash_initiation_date: date,
    clearing_house_business_days: int,
    rejected_payment: bool,
    resubmitted_on: date | None,
    cal: BusinessCalendar,
) -> tuple[date | None, bool]:
    if rejected_payment:
        if resubmitted_on is None:
            return None, True
        start = resubmitted_on
    else:
        start = cash_initiation_date
    expected = (
        start
        if clearing_house_business_days == 0
        else cal.add_business_days(start, clearing_house_business_days)
    )
    problem = cal.check_horizon(expected)
    if problem:
        raise ValueError(problem)
    return expected, expected > due


def _cash_initiation_date(
    cal: BusinessCalendar, payday: date, due: date, clearing_days: int
) -> date:
    """Step back ``clearing_days`` business days on ``cal``, never before ``payday``."""
    current = due
    remaining = clearing_days
    while remaining > 0 and current > payday:
        current -= timedelta(days=1)
        if cal.add_business_days(current - timedelta(days=1), 1) == current:
            remaining -= 1
    return max(payday, current)


def payday_super_deadline(
    payday: date,
    *,
    kind: PaydaySuperKind | str = PaydaySuperKind.USUAL,
    clearing_house_business_days: int = 0,
    rejected_payment: bool = False,
    returned_on: date | None = None,
    resubmitted_on: date | None = None,
    calendar: BusinessCalendar | None = None,
) -> PaydaySuperDeadline:
    """Compute the statutory Payday Super fund-receipt deadline for ``payday``."""
    resolved_kind = PaydaySuperKind(kind)
    _validate_payday_super_inputs(
        payday, clearing_house_business_days, rejected_payment, returned_on, resubmitted_on
    )
    cal: BusinessCalendar = calendar if calendar is not None else AuBusinessCalendar()
    due, business_days, reviewed_until, citation, source_url = _resolve_super_due(
        payday, resolved_kind, cal
    )
    cash_initiation_date = _cash_initiation_date(cal, payday, due, clearing_house_business_days)
    expected_receipt_date, breach_risk = _resolve_expected_receipt(
        due, cash_initiation_date, clearing_house_business_days, rejected_payment, resubmitted_on, cal
    )
    later: tuple[date, ...] = ()
    if business_days and isinstance(cal, AuBusinessCalendar):
        later = cal._possible_due_dates(payday, business_days)[1:]
    return PaydaySuperDeadline(
        payday=payday,
        kind=resolved_kind,
        due_date=due,
        cash_initiation_date=cash_initiation_date,
        business_days=business_days,
        receipt_requirement=PAYDAY_SUPER_RECEIPT_REQUIREMENT,
        rejected_payment=rejected_payment,
        returned_on=returned_on,
        resubmitted_on=resubmitted_on,
        expected_receipt_date=expected_receipt_date,
        statutory_breach_risk=breach_risk,
        as_at=reviewed_until,
        source_citation=citation,
        source_url=source_url,
        later_possible_due_dates=later,
    )


__all__ = [
    "AuBusinessCalendar",
    "PAYDAY_SUPER_INITIAL_BUSINESS_DAYS",
    "PAYDAY_SUPER_RECEIPT_REQUIREMENT",
    "PaydaySuperDeadline",
    "PaydaySuperKind",
    "payday_super_deadline",
]
