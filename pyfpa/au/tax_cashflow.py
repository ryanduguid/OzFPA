# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Deterministic Australian cashflow and statutory tax due-date overlay.

Combines monthly operating cashflows with statutory Australian tax and
superannuation due dates by reusing the pack's verified calendar, rate and
due-date modules:

- BAS / GST (``pyfpa.au.gst``)
- PAYG withholding (``pyfpa.au.paygw``)
- PAYG instalments (``pyfpa.au.payg_instalments``)
- Payday Super 7-business-day fund-receipt deadlines, including the 20-business-day
  initial-contribution period and rejected or returned payment handling
  (``pyfpa.au.super_guarantee`` and ``pyfpa.au.rates``)
- State and territory payroll tax (``pyfpa.au.payroll_tax``)
- Company income tax (``pyfpa.au.company_tax``)
- FBT annual returns and quarterly FBT instalments (``pyfpa.au.fbt`` and
  ``pyfpa.au.gst``)

Every scheduled obligation carries primary statutory source citations and an
``as_at`` verification horizon from the underlying YAML tables. Unsupported
periods, jurisdictions or channel combinations fail closed with ``ValueError``.
"""

from __future__ import annotations

import math
import re
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from datetime import date, timedelta
from enum import Enum

import pandas as pd

from pyfpa.au.calendar import fy_label, fy_quarter_label
from pyfpa.au.company_tax import (
    CompanyTaxCategory,
    company_tax_due_date,
    company_tax_nominal_due_date,
)
from pyfpa.au.fbt import fbt_due_date, fbt_nominal_due_date
from pyfpa.au.gst import (
    GstAssumptions,
    LodgmentChannel,
    _validate_monthly_series,
    bas_schedule,
    monthly_activity_statement_due_date,
    monthly_activity_statement_nominal_due_date,
    quarterly_bas_due_date,
    quarterly_bas_nominal_due_date,
)
from pyfpa.au.payg_instalments import NotifiedAmount, payg_instalment_schedule
from pyfpa.au.paygw import paygw_due_rule
from pyfpa.au.payroll_tax import payroll_tax_due_rule
from pyfpa.au.rates import (
    JURISDICTIONS,
    load_company_tax_data,
    load_fbt_data,
    load_gst_bas_data,
    load_payroll_tax_data,
    load_public_holidays,
    load_super_guarantee_data,
    require_dates_reviewed,
    require_holidays_reviewed,
)
from pyfpa.au.super_guarantee import BusinessCalendar, super_due_rule

PAYDAY_SUPER_INITIAL_BUSINESS_DAYS = 20
PAYDAY_SUPER_RECEIPT_REQUIREMENT = "fund_receipt_with_allocation_info"

_ATO_BAS_URL = (
    "https://www.ato.gov.au/businesses-and-organisations/preparing-lodging-and-paying/"
    "business-activity-statements-bas/due-dates-for-lodging-and-paying-your-bas"
)
_ATO_PAYGW_URL = "https://www.ato.gov.au/law/view/document?docid=PAC/19530001/Sch1-16-75"
_ATO_PAYGI_URL = "https://www.ato.gov.au/law/view/document?docid=PAC/19530001/Sch1-45-61"
_ATO_PAYDAY_SUPER_URL = (
    "https://www.ato.gov.au/businesses-and-organisations/super-for-employers/"
    "paying-super-on-payday/payment-deadlines-for-payday-super"
)
_ATO_QUARTERLY_SUPER_URL = (
    "https://www.ato.gov.au/businesses-and-organisations/super-for-employers/"
    "quarterly-super-to-30-june-2026/paying-super-contributions/super-payment-due-dates"
)
_ATO_COMPANY_TAX_URL = (
    "https://www.ato.gov.au/tax-and-super-professionals/for-tax-professionals/"
    "prepare-and-lodge/registered-agent-lodgment-program/due-dates-for-tax-returns-by-client-type/"
    "companies-and-super-funds"
)
_ATO_FBT_URL = (
    "https://www.ato.gov.au/businesses-and-organisations/hiring-and-paying-your-workers/"
    "fringe-benefits-tax/fbt-registration-lodgment-payment-and-reporting/"
    "lodging-your-fbt-return-and-paying"
)

_PARENS_RE = re.compile(r"\(([^)]+)\)")
_STATE_CODE_RE = re.compile(r"\b(?:NSW|VIC|QLD|WA|SA|TAS|ACT|NT)\b")


class TaxObligationType(str, Enum):
    """Statutory Australian tax and superannuation obligation categories."""

    BAS_GST = "bas_gst"
    PAYG_WITHHOLDING = "payg_withholding"
    PAYG_INSTALMENT = "payg_instalment"
    PAYDAY_SUPER = "payday_super"
    PAYROLL_TAX = "payroll_tax"
    COMPANY_TAX = "company_tax"
    FBT_RETURN = "fbt_return"
    FBT_INSTALMENT = "fbt_instalment"


class PaydaySuperKind(str, Enum):
    """Statutory Payday Super period classification from 1 July 2026."""

    USUAL = "usual"
    INITIAL_CONTRIBUTION = "initial_contribution"


class AuBusinessCalendar:
    """Australian business-day calendar backed by ``public_holidays.yaml``.

    Excludes weekends and any public holiday applying across the whole of any
    Australian state or territory (ITAA 1997 s 995-1; SGAA 1992 s 6(1)).
    Fails closed when a queried day falls outside the verified holiday span.
    """

    def __init__(self) -> None:
        raw = load_public_holidays()
        self._reviewed_from: date = raw["reviewed_from"]
        self._reviewed_until: date = raw["reviewed_until"]
        self._holidays: dict[date, str] = dict(raw["holidays"])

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
    """Statutory super guarantee fund-receipt deadline and payment timing."""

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


@dataclass(frozen=True)
class PaydaySuperEntry:
    """One payday's super guarantee obligation for the cashflow overlay."""

    payday: date
    amount: float
    kind: PaydaySuperKind = PaydaySuperKind.USUAL
    clearing_house_business_days: int = 0
    rejected_payment: bool = False
    returned_on: date | None = None
    resubmitted_on: date | None = None


@dataclass(frozen=True)
class PaygWithholdingEntry:
    """One payday's PAYG withholding amount and withholder settings."""

    payday: date
    amount: float
    withholder: str = "medium"
    deferred_bas_payer: bool = False
    channel: LodgmentChannel | str = LodgmentChannel.ORIGINAL
    december_agent_date: bool = False


@dataclass(frozen=True)
class PayrollTaxEntry:
    """One month's state or territory payroll tax obligation."""

    month: pd.Period
    amount: float
    jurisdiction: str


@dataclass(frozen=True)
class CompanyTaxEntry:
    """One income year's company income tax balancing payment."""

    income_year: int
    amount: float
    category: CompanyTaxCategory | str


@dataclass(frozen=True)
class FbtReturnEntry:
    """One FBT year's return balancing payment (negative for a refund)."""

    fbt_year: int
    amount: float
    channel: LodgmentChannel | str = LodgmentChannel.ORIGINAL


@dataclass(frozen=True)
class FbtInstalmentEntry:
    """One quarter's FBT instalment payable on an activity statement."""

    quarter_end: pd.Period
    amount: float
    deferred_bas_payer: bool = True
    channel: LodgmentChannel | str = LodgmentChannel.ORIGINAL
    december_agent_date: bool = False


@dataclass(frozen=True)
class TaxObligation:
    """One dated statutory tax or super obligation with primary citations."""

    obligation_type: TaxObligationType
    period_label: str
    nominal_due_date: date
    due_date: date
    cash_date: date
    amount: float
    jurisdiction: str
    as_at: date
    source_citation: str
    source_url: str
    statutory_breach_risk: bool = False
    notes: str = ""


@dataclass(frozen=True)
class TaxCashflowOverlay:
    """Monthly operating cashflow overlaid with statutory tax due dates."""

    periods: pd.DataFrame
    obligations: tuple[TaxObligation, ...]
    unmapped_obligations: tuple[TaxObligation, ...]

    def obligations_frame(self) -> pd.DataFrame:
        """Return every scheduled obligation as a DataFrame with metadata."""
        columns = [
            "due_date",
            "nominal_due_date",
            "cash_date",
            "obligation_type",
            "period_label",
            "amount",
            "jurisdiction",
            "as_at",
            "source_citation",
            "source_url",
            "statutory_breach_risk",
            "notes",
        ]
        rows = [
            {
                "due_date": item.due_date,
                "nominal_due_date": item.nominal_due_date,
                "cash_date": item.cash_date,
                "obligation_type": item.obligation_type.value,
                "period_label": item.period_label,
                "amount": item.amount,
                "jurisdiction": item.jurisdiction,
                "as_at": item.as_at,
                "source_citation": item.source_citation,
                "source_url": item.source_url,
                "statutory_breach_risk": item.statutory_breach_risk,
                "notes": item.notes,
            }
            for item in self.obligations
        ]
        return pd.DataFrame(rows, columns=columns)


def _require_non_negative_int(value: int, name: str) -> None:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise ValueError(f"{name} must be a whole number of 0 or more")


def _require_finite_amount(amount: float, name: str, *, allow_negative: bool = False) -> float:
    if isinstance(amount, bool) or not math.isfinite(amount):
        raise ValueError(f"{name} must be a finite number")
    if not allow_negative and amount < 0:
        raise ValueError(f"{name} must be 0 or more")
    return float(amount)


def _holiday_applies_to_jurisdiction(description: str, jurisdiction: str) -> bool:
    """Return True when a public_holidays.yaml label applies to ``jurisdiction``."""
    for part in description.split(";"):
        match = _PARENS_RE.search(part)
        if match is None:
            return True
        qualifier = match.group(1)
        listed = set(_STATE_CODE_RE.findall(qualifier))
        if "excluding" in qualifier.lower():
            if jurisdiction not in listed:
                return True
        elif jurisdiction in listed:
            return True
    return False


def _roll_payroll_tax_public_holiday(due: date, jurisdiction: str) -> date:
    """Roll a state payroll tax date past public holidays applying in ``jurisdiction``."""
    holidays: dict[date, str] = load_public_holidays()["holidays"]
    current = due
    while True:
        require_holidays_reviewed(current)
        if current.weekday() >= 5:
            current += timedelta(days=1)
            continue
        label = holidays.get(current)
        if label is not None and _holiday_applies_to_jurisdiction(label, jurisdiction):
            current += timedelta(days=1)
            continue
        return current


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
    """Compute the statutory Payday Super fund-receipt deadline for ``payday``.

    From 1 July 2026 (Payday Super), the super fund must receive the
    contribution with sufficient allocation information within 7 business days
    after payday (20 business days for an initial contribution for a new
    employee or new complying fund), excluding weekends and public holidays
    applying across any Australian state or territory.

    A rejected or returned payment does not satisfy the statutory receipt
    requirement and does not extend ``due_date``. When ``rejected_payment`` is
    True, ``statutory_breach_risk`` is True unless ``resubmitted_on`` plus
    ``clearing_house_business_days`` lands on or before ``due_date``.
    """
    kind = PaydaySuperKind(kind)
    _require_non_negative_int(clearing_house_business_days, "clearing_house_business_days")
    if not rejected_payment and (returned_on is not None or resubmitted_on is not None):
        raise ValueError("returned_on and resubmitted_on require rejected_payment=True")
    if returned_on is not None and returned_on < payday:
        raise ValueError("returned_on cannot precede payday")
    if resubmitted_on is not None and resubmitted_on < (returned_on or payday):
        raise ValueError("resubmitted_on cannot precede returned_on or payday")

    require_dates_reviewed("super_guarantee.yaml", payday)
    data = load_super_guarantee_data()
    payday_super_from: date = data["payday_super_from"]
    reviewed_until: date = data["reviewed_until"]
    cal: BusinessCalendar = calendar if calendar is not None else AuBusinessCalendar()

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
        source_url = _ATO_PAYDAY_SUPER_URL
    else:
        if kind is PaydaySuperKind.INITIAL_CONTRIBUTION:
            raise ValueError(
                "initial_contribution 20-business-day period applies only from 1 July 2026 under Payday Super"
            )
        due = super_due_rule(cal)(payday)
        business_days = 0
        citation = "Superannuation Guarantee (Administration) Act 1992 s 23 & s 46 (quarterly regime)"
        source_url = _ATO_QUARTERLY_SUPER_URL

    if clearing_house_business_days == 0:
        cash_initiation_date = due
    else:
        au_cal = cal if isinstance(cal, AuBusinessCalendar) else AuBusinessCalendar()
        cash_initiation_date = max(payday, au_cal.subtract_business_days(due, clearing_house_business_days))

    expected_receipt_date: date | None
    if not rejected_payment:
        expected_receipt_date = due
        statutory_breach_risk = False
    elif resubmitted_on is None:
        expected_receipt_date = None
        statutory_breach_risk = True
    else:
        expected_receipt_date = (
            resubmitted_on
            if clearing_house_business_days == 0
            else cal.add_business_days(resubmitted_on, clearing_house_business_days)
        )
        problem = cal.check_horizon(expected_receipt_date)
        if problem:
            raise ValueError(problem)
        statutory_breach_risk = expected_receipt_date > due

    return PaydaySuperDeadline(
        payday=payday,
        kind=kind,
        due_date=due,
        cash_initiation_date=cash_initiation_date,
        business_days=business_days,
        receipt_requirement=PAYDAY_SUPER_RECEIPT_REQUIREMENT,
        rejected_payment=rejected_payment,
        returned_on=returned_on,
        resubmitted_on=resubmitted_on,
        expected_receipt_date=expected_receipt_date,
        statutory_breach_risk=statutory_breach_risk,
        as_at=reviewed_until,
        source_citation=citation,
        source_url=source_url,
    )


def _bas_obligations(
    bas_net_gst: pd.Series | None,
    assumptions: GstAssumptions | None,
) -> list[TaxObligation]:
    if bas_net_gst is None:
        return []
    schedule = bas_schedule(bas_net_gst, assumptions)
    as_at: date = load_gst_bas_data()["reviewed_until"]
    citation = (
        "A New Tax System (Goods and Services Tax) Act 1999 Div 31 & Div 33; "
        "TAA 1953 s 8AAZMB & Sch 1 s 388-52"
    )
    return [
        TaxObligation(
            obligation_type=TaxObligationType.BAS_GST,
            period_label=str(row.period_label),
            nominal_due_date=row.nominal_due_date,
            due_date=row.due_date,
            cash_date=row.due_date,
            amount=float(row.amount),
            jurisdiction="AU",
            as_at=as_at,
            source_citation=citation,
            source_url=_ATO_BAS_URL,
        )
        for row in schedule.itertuples(index=False)
    ]


def _paygw_nominal_due_date(entry: PaygWithholdingEntry) -> date:
    channel = LodgmentChannel(entry.channel)
    month = pd.Period(entry.payday, freq="M")
    quarter_end = pd.Period(entry.payday, freq="Q-JUN").asfreq("M", how="end")
    if entry.withholder == "small" and entry.deferred_bas_payer:
        return quarterly_bas_nominal_due_date(quarter_end, channel)
    if entry.withholder == "small":
        return monthly_activity_statement_nominal_due_date(
            quarter_end, december_agent_date=entry.december_agent_date
        )
    if entry.deferred_bas_payer and month == quarter_end:
        return quarterly_bas_nominal_due_date(month, channel)
    return monthly_activity_statement_nominal_due_date(
        month, december_agent_date=entry.december_agent_date
    )


def _payg_withholding_obligations(entries: Sequence[PaygWithholdingEntry]) -> list[TaxObligation]:
    if not entries:
        return []
    as_at: date = load_gst_bas_data()["reviewed_until"]
    citation = "Taxation Administration Act 1953 Sch 1 s 16-75; s 8AAZMB & Sch 1 s 388-52"
    obligations: list[TaxObligation] = []
    for entry in entries:
        amount = _require_finite_amount(entry.amount, "payg_withholding amount")
        rule = paygw_due_rule(
            entry.withholder,
            deferred_bas_payer=entry.deferred_bas_payer,
            channel=entry.channel,
            december_agent_date=entry.december_agent_date,
        )
        due = rule(entry.payday)
        nominal = _paygw_nominal_due_date(entry)
        obligations.append(
            TaxObligation(
                obligation_type=TaxObligationType.PAYG_WITHHOLDING,
                period_label=entry.payday.isoformat(),
                nominal_due_date=nominal,
                due_date=due,
                cash_date=due,
                amount=amount,
                jurisdiction="AU",
                as_at=as_at,
                source_citation=citation,
                source_url=_ATO_PAYGW_URL,
            )
        )
    return obligations


def _payg_instalment_obligations(
    instalment_income: pd.Series | None,
    *,
    deferred_bas_payer: bool,
    rate: float | None,
    notified_amounts: Mapping[str, NotifiedAmount] | None,
    channel: LodgmentChannel | str,
    december_agent_date: bool,
) -> list[TaxObligation]:
    if instalment_income is None:
        return []
    schedule = payg_instalment_schedule(
        instalment_income,
        deferred_bas_payer=deferred_bas_payer,
        rate=rate,
        notified_amounts=notified_amounts,
        channel=channel,
        december_agent_date=december_agent_date,
    )
    resolved_channel = LodgmentChannel(channel)
    notices = notified_amounts or {}
    as_at: date = load_gst_bas_data()["reviewed_until"]
    citation = "Taxation Administration Act 1953 Sch 1 s 45-61, s 45-110 & s 45-112; s 8AAZMB"
    obligations: list[TaxObligation] = []
    for row in schedule.itertuples(index=False):
        quarter_end = pd.Period(row.quarter, freq="Q-JUN").asfreq("M", how="end")
        notice = notices.get(str(quarter_end))
        if notice is not None and notice.notified_on > quarter_end.end_time.date():
            nominal = notice.notified_on + timedelta(days=21)
        elif deferred_bas_payer:
            nominal = quarterly_bas_nominal_due_date(quarter_end, resolved_channel)
        else:
            nominal = monthly_activity_statement_nominal_due_date(
                quarter_end, december_agent_date=december_agent_date
            )
        obligations.append(
            TaxObligation(
                obligation_type=TaxObligationType.PAYG_INSTALMENT,
                period_label=str(row.quarter),
                nominal_due_date=nominal,
                due_date=row.due_date,
                cash_date=row.due_date,
                amount=float(row.amount),
                jurisdiction="AU",
                as_at=as_at,
                source_citation=citation,
                source_url=_ATO_PAYGI_URL,
            )
        )
    return obligations


def _payday_super_obligations(
    entries: Sequence[PaydaySuperEntry],
    calendar: BusinessCalendar | None,
) -> list[TaxObligation]:
    obligations: list[TaxObligation] = []
    for entry in entries:
        amount = _require_finite_amount(entry.amount, "payday_super amount")
        deadline = payday_super_deadline(
            entry.payday,
            kind=entry.kind,
            clearing_house_business_days=entry.clearing_house_business_days,
            rejected_payment=entry.rejected_payment,
            returned_on=entry.returned_on,
            resubmitted_on=entry.resubmitted_on,
            calendar=calendar,
        )
        cash_date = (
            entry.resubmitted_on
            if entry.rejected_payment and entry.resubmitted_on is not None
            else deadline.cash_initiation_date
        )
        note_parts = [
            "Statutory obligation is receipt by the super fund with sufficient allocation information."
        ]
        if deadline.kind is PaydaySuperKind.INITIAL_CONTRIBUTION:
            note_parts.append("20-business-day initial-contribution period applied.")
        if deadline.rejected_payment:
            note_parts.append(
                "Rejected or returned payment does not extend the statutory due date."
            )
        obligations.append(
            TaxObligation(
                obligation_type=TaxObligationType.PAYDAY_SUPER,
                period_label=entry.payday.isoformat(),
                nominal_due_date=deadline.due_date,
                due_date=deadline.due_date,
                cash_date=cash_date,
                amount=amount,
                jurisdiction="AU",
                as_at=deadline.as_at,
                source_citation=deadline.source_citation,
                source_url=deadline.source_url,
                statutory_breach_risk=deadline.statutory_breach_risk,
                notes=" ".join(note_parts),
            )
        )
    return obligations


def _payroll_tax_obligations(entries: Sequence[PayrollTaxEntry]) -> list[TaxObligation]:
    if not entries:
        return []
    data = load_payroll_tax_data()
    as_at: date = data["reviewed_until"]
    due_rules_data = data["due_dates"]
    obligations: list[TaxObligation] = []
    for entry in entries:
        if not isinstance(entry.month, pd.Period) or entry.month.freqstr != "M":
            raise ValueError("payroll_tax month must be a monthly pandas.Period")
        amount = _require_finite_amount(entry.amount, "payroll_tax amount")
        key = entry.jurisdiction.strip().upper()
        if key not in JURISDICTIONS:
            raise ValueError(
                f"unknown jurisdiction {entry.jurisdiction!r}; expected one of {JURISDICTIONS}"
            )
        rule = payroll_tax_due_rule(key)
        nominal = rule(entry.month.end_time.date())
        due = _roll_payroll_tax_public_holiday(nominal, key)
        obligations.append(
            TaxObligation(
                obligation_type=TaxObligationType.PAYROLL_TAX,
                period_label=str(entry.month),
                nominal_due_date=nominal,
                due_date=due,
                cash_date=due,
                amount=amount,
                jurisdiction=key,
                as_at=as_at,
                source_citation=f"{key} payroll tax monthly lodgment due-date rules",
                source_url=str(due_rules_data[key]["source_url"]),
            )
        )
    return obligations


def _company_tax_obligations(entries: Sequence[CompanyTaxEntry]) -> list[TaxObligation]:
    if not entries:
        return []
    recorded: dict[int, dict[str, date]] = load_company_tax_data()["payment_due"]
    citation = "Income Tax Assessment Act 1997; TAA 1953 s 8AAZMB; ATO lodgment program"
    obligations: list[TaxObligation] = []
    for entry in entries:
        amount = _require_finite_amount(entry.amount, "company_tax amount")
        nominal = company_tax_nominal_due_date(entry.income_year, entry.category)
        due = company_tax_due_date(entry.income_year, entry.category)
        as_at = max(recorded[entry.income_year].values())
        obligations.append(
            TaxObligation(
                obligation_type=TaxObligationType.COMPANY_TAX,
                period_label=f"{entry.income_year - 1}-{entry.income_year % 100:02d}",
                nominal_due_date=nominal,
                due_date=due,
                cash_date=due,
                amount=amount,
                jurisdiction="AU",
                as_at=as_at,
                source_citation=citation,
                source_url=_ATO_COMPANY_TAX_URL,
            )
        )
    return obligations


def _fbt_return_obligations(entries: Sequence[FbtReturnEntry]) -> list[TaxObligation]:
    if not entries:
        return []
    as_at: date = load_fbt_data()["reviewed_until"]
    citation = "Fringe Benefits Tax Assessment Act 1986 s 68 & s 90; TAA 1953 s 8AAZMB"
    obligations: list[TaxObligation] = []
    for entry in entries:
        amount = _require_finite_amount(entry.amount, "fbt_return amount", allow_negative=True)
        nominal = fbt_nominal_due_date(entry.fbt_year, entry.channel)
        due = fbt_due_date(entry.fbt_year, entry.channel)
        obligations.append(
            TaxObligation(
                obligation_type=TaxObligationType.FBT_RETURN,
                period_label=str(entry.fbt_year),
                nominal_due_date=nominal,
                due_date=due,
                cash_date=due,
                amount=amount,
                jurisdiction="AU",
                as_at=as_at,
                source_citation=citation,
                source_url=_ATO_FBT_URL,
            )
        )
    return obligations


def _fbt_instalment_obligations(entries: Sequence[FbtInstalmentEntry]) -> list[TaxObligation]:
    if not entries:
        return []
    as_at: date = load_gst_bas_data()["reviewed_until"]
    citation = "Fringe Benefits Tax Assessment Act 1986 s 103; TAA 1953 s 8AAZMB & Sch 1 s 388-52"
    obligations: list[TaxObligation] = []
    for entry in entries:
        if not isinstance(entry.quarter_end, pd.Period) or entry.quarter_end.freqstr != "M":
            raise ValueError("fbt_instalment quarter_end must be a monthly pandas.Period")
        if entry.quarter_end.month not in (3, 6, 9, 12):
            raise ValueError(
                f"fbt_instalment quarter_end must end a quarter (March, June, September or December), "
                f"got {entry.quarter_end}"
            )
        amount = _require_finite_amount(entry.amount, "fbt_instalment amount")
        channel = LodgmentChannel(entry.channel)
        if entry.december_agent_date and entry.deferred_bas_payer:
            raise ValueError(
                "december_agent_date cannot apply to a deferred BAS payer, which lodges no monthly GST"
            )
        if entry.december_agent_date and channel is not LodgmentChannel.AGENT:
            raise ValueError("december_agent_date applies only with the AGENT channel")
        if (
            channel is not LodgmentChannel.ORIGINAL
            and not entry.deferred_bas_payer
            and not entry.december_agent_date
        ):
            raise ValueError(
                "a lodgment channel applies only to a deferred BAS payer, or with december_agent_date"
            )
        if entry.deferred_bas_payer:
            nominal = quarterly_bas_nominal_due_date(entry.quarter_end, channel)
            due = quarterly_bas_due_date(entry.quarter_end, channel)
        else:
            nominal = monthly_activity_statement_nominal_due_date(
                entry.quarter_end, december_agent_date=entry.december_agent_date
            )
            due = monthly_activity_statement_due_date(
                entry.quarter_end, december_agent_date=entry.december_agent_date
            )
        quarter_label = str(entry.quarter_end.asfreq("Q-JUN"))
        obligations.append(
            TaxObligation(
                obligation_type=TaxObligationType.FBT_INSTALMENT,
                period_label=quarter_label,
                nominal_due_date=nominal,
                due_date=due,
                cash_date=due,
                amount=amount,
                jurisdiction="AU",
                as_at=as_at,
                source_citation=citation,
                source_url=_ATO_BAS_URL,
            )
        )
    return obligations


def build_tax_cashflow_overlay(
    operating_cashflow: pd.Series,
    *,
    opening_cash: float = 0.0,
    bas_net_gst: pd.Series | None = None,
    gst_assumptions: GstAssumptions | None = None,
    payg_withholding: Sequence[PaygWithholdingEntry] = (),
    payg_instalment_income: pd.Series | None = None,
    payg_instalment_deferred_bas_payer: bool = True,
    payg_instalment_rate: float | None = None,
    payg_instalment_notified: Mapping[str, NotifiedAmount] | None = None,
    payg_instalment_channel: LodgmentChannel | str = LodgmentChannel.ORIGINAL,
    payg_instalment_december_agent_date: bool = False,
    payday_super: Sequence[PaydaySuperEntry] = (),
    payroll_tax: Sequence[PayrollTaxEntry] = (),
    company_tax: Sequence[CompanyTaxEntry] = (),
    fbt_returns: Sequence[FbtReturnEntry] = (),
    fbt_instalments: Sequence[FbtInstalmentEntry] = (),
    calendar: BusinessCalendar | None = None,
) -> TaxCashflowOverlay:
    """Overlay statutory Australian tax due dates onto monthly operating cashflows.

    ``operating_cashflow`` must have a consecutive monthly ``PeriodIndex`` with
    at least 1 period and finite numeric values. Obligations whose ``cash_date``
    falls inside ``operating_cashflow.index`` are aggregated into their cash
    month; obligations landing outside the window are returned in
    ``unmapped_obligations`` so no statutory liability is silently dropped.
    """
    _validate_monthly_series(operating_cashflow)
    if operating_cashflow.empty:
        raise ValueError("operating_cashflow must contain at least 1 monthly period")
    opening = _require_finite_amount(opening_cash, "opening_cash", allow_negative=True)

    ordered_cashflow = operating_cashflow.sort_index()
    months = ordered_cashflow.index

    all_obligations = (
        _bas_obligations(bas_net_gst, gst_assumptions)
        + _payg_withholding_obligations(payg_withholding)
        + _payg_instalment_obligations(
            payg_instalment_income,
            deferred_bas_payer=payg_instalment_deferred_bas_payer,
            rate=payg_instalment_rate,
            notified_amounts=payg_instalment_notified,
            channel=payg_instalment_channel,
            december_agent_date=payg_instalment_december_agent_date,
        )
        + _payday_super_obligations(payday_super, calendar)
        + _payroll_tax_obligations(payroll_tax)
        + _company_tax_obligations(company_tax)
        + _fbt_return_obligations(fbt_returns)
        + _fbt_instalment_obligations(fbt_instalments)
    )
    all_obligations.sort(
        key=lambda item: (
            item.due_date,
            item.cash_date,
            item.obligation_type.value,
            item.period_label,
            item.jurisdiction,
        )
    )

    obligation_cols = [kind.value for kind in TaxObligationType]
    table = pd.DataFrame(0.0, index=months, columns=["operating_cashflow", *obligation_cols])
    table["operating_cashflow"] = [float(value) for value in ordered_cashflow]

    month_set = set(months)
    unmapped: list[TaxObligation] = []
    for item in all_obligations:
        cash_month = pd.Period(item.cash_date, freq="M")
        if cash_month in month_set:
            table.loc[cash_month, item.obligation_type.value] += item.amount
        else:
            unmapped.append(item)

    table["total_tax_cashflow"] = table[obligation_cols].sum(axis=1)
    table["net_cashflow_after_tax"] = table["operating_cashflow"] - table["total_tax_cashflow"]
    table["closing_cash"] = opening + table["net_cashflow_after_tax"].cumsum()
    table["fy_label"] = [fy_label(period) for period in months]
    table["fy_quarter"] = [fy_quarter_label(period) for period in months]

    return TaxCashflowOverlay(
        periods=table,
        obligations=tuple(all_obligations),
        unmapped_obligations=tuple(unmapped),
    )


__all__ = [
    "AuBusinessCalendar",
    "CompanyTaxEntry",
    "FbtInstalmentEntry",
    "FbtReturnEntry",
    "PAYDAY_SUPER_INITIAL_BUSINESS_DAYS",
    "PAYDAY_SUPER_RECEIPT_REQUIREMENT",
    "PaydaySuperDeadline",
    "PaydaySuperEntry",
    "PaydaySuperKind",
    "PaygWithholdingEntry",
    "PayrollTaxEntry",
    "TaxCashflowOverlay",
    "TaxObligation",
    "TaxObligationType",
    "build_tax_cashflow_overlay",
    "payday_super_deadline",
]
