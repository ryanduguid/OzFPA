# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Deterministic Australian cashflow and statutory tax due-date overlay.

Combines monthly operating cashflows with statutory Australian tax and
superannuation due dates by reusing the pack's verified calendar, rate and
due-date modules: BAS / GST, PAYG withholding, PAYG instalments, Payday Super
7-business-day fund-receipt deadlines (including initial-contribution and
rejected-payment handling), state payroll tax, company tax and FBT.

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
from pyfpa.au.payday_super import (
    PAYDAY_SUPER_INITIAL_BUSINESS_DAYS,
    PAYDAY_SUPER_RECEIPT_REQUIREMENT,
    AuBusinessCalendar,
    PaydaySuperDeadline,
    PaydaySuperKind,
    payday_super_deadline,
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
    require_holidays_reviewed,
)
from pyfpa.au.super_guarantee import BusinessCalendar

_ATO_BAS_URL = (
    "https://www.ato.gov.au/businesses-and-organisations/preparing-lodging-and-paying/"
    "business-activity-statements-bas/due-dates-for-lodging-and-paying-your-bas"
)
_ATO_PAYGW_URL = "https://www.ato.gov.au/law/view/document?docid=PAC/19530001/Sch1-16-75"
_ATO_PAYGI_URL = "https://www.ato.gov.au/law/view/document?docid=PAC/19530001/Sch1-45-61"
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
class PaygInstalmentInput:
    """Quarterly PAYG instalment inputs for the cashflow overlay."""

    instalment_income: pd.Series
    deferred_bas_payer: bool = True
    rate: float | None = None
    notified_amounts: Mapping[str, NotifiedAmount] | None = None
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
class TaxOverlayInputs:
    """Bundle of statutory tax inputs overlaid onto monthly operating cashflows."""

    bas_net_gst: pd.Series | None = None
    gst_assumptions: GstAssumptions | None = None
    payg_withholding: Sequence[PaygWithholdingEntry] = ()
    payg_instalments: PaygInstalmentInput | None = None
    payday_super: Sequence[PaydaySuperEntry] = ()
    payroll_tax: Sequence[PayrollTaxEntry] = ()
    company_tax: Sequence[CompanyTaxEntry] = ()
    fbt_returns: Sequence[FbtReturnEntry] = ()
    fbt_instalments: Sequence[FbtInstalmentEntry] = ()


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
            "due_date", "nominal_due_date", "cash_date", "obligation_type", "period_label",
            "amount", "jurisdiction", "as_at", "source_citation", "source_url",
            "statutory_breach_risk", "notes",
        ]
        rows = [
            {
                "due_date": item.due_date, "nominal_due_date": item.nominal_due_date,
                "cash_date": item.cash_date, "obligation_type": item.obligation_type.value,
                "period_label": item.period_label, "amount": item.amount,
                "jurisdiction": item.jurisdiction, "as_at": item.as_at,
                "source_citation": item.source_citation, "source_url": item.source_url,
                "statutory_breach_risk": item.statutory_breach_risk, "notes": item.notes,
            }
            for item in self.obligations
        ]
        return pd.DataFrame(rows, columns=columns)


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


def _bas_obligations(bas_net_gst: pd.Series | None, assumptions: GstAssumptions | None) -> list[TaxObligation]:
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
            TaxObligationType.BAS_GST, str(row.period_label), row.nominal_due_date,
            row.due_date, row.due_date, float(row.amount), "AU", as_at, citation, _ATO_BAS_URL,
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
        due = paygw_due_rule(
            entry.withholder, deferred_bas_payer=entry.deferred_bas_payer,
            channel=entry.channel, december_agent_date=entry.december_agent_date,
        )(entry.payday)
        obligations.append(
            TaxObligation(
                TaxObligationType.PAYG_WITHHOLDING, entry.payday.isoformat(),
                _paygw_nominal_due_date(entry), due, due, amount, "AU", as_at, citation, _ATO_PAYGW_URL,
            )
        )
    return obligations


def _payg_instalment_obligations(spec: PaygInstalmentInput | None) -> list[TaxObligation]:
    if spec is None:
        return []
    schedule = payg_instalment_schedule(
        spec.instalment_income, deferred_bas_payer=spec.deferred_bas_payer,
        rate=spec.rate, notified_amounts=spec.notified_amounts,
        channel=spec.channel, december_agent_date=spec.december_agent_date,
    )
    resolved_channel = LodgmentChannel(spec.channel)
    notices = spec.notified_amounts or {}
    as_at: date = load_gst_bas_data()["reviewed_until"]
    citation = "Taxation Administration Act 1953 Sch 1 s 45-61, s 45-110 & s 45-112; s 8AAZMB"
    obligations: list[TaxObligation] = []
    for row in schedule.itertuples(index=False):
        quarter_end = pd.Period(row.quarter, freq="Q-JUN").asfreq("M", how="end")
        notice = notices.get(str(quarter_end))
        if notice is not None and notice.notified_on > quarter_end.end_time.date():
            nominal = notice.notified_on + timedelta(days=21)
        elif spec.deferred_bas_payer:
            nominal = quarterly_bas_nominal_due_date(quarter_end, resolved_channel)
        else:
            nominal = monthly_activity_statement_nominal_due_date(
                quarter_end, december_agent_date=spec.december_agent_date
            )
        obligations.append(
            TaxObligation(
                TaxObligationType.PAYG_INSTALMENT, str(row.quarter), nominal,
                row.due_date, row.due_date, float(row.amount), "AU", as_at, citation, _ATO_PAYGI_URL,
            )
        )
    return obligations


def _payday_super_obligations(
    entries: Sequence[PaydaySuperEntry], calendar: BusinessCalendar | None
) -> list[TaxObligation]:
    obligations: list[TaxObligation] = []
    for entry in entries:
        amount = _require_finite_amount(entry.amount, "payday_super amount")
        deadline = payday_super_deadline(
            entry.payday, kind=entry.kind, clearing_house_business_days=entry.clearing_house_business_days,
            rejected_payment=entry.rejected_payment, returned_on=entry.returned_on,
            resubmitted_on=entry.resubmitted_on, calendar=calendar,
        )
        cash_date = (
            entry.resubmitted_on
            if entry.rejected_payment and entry.resubmitted_on is not None
            else deadline.cash_initiation_date
        )
        notes = ["Statutory obligation is receipt by the super fund with sufficient allocation information."]
        if deadline.kind is PaydaySuperKind.INITIAL_CONTRIBUTION:
            notes.append("20-business-day initial-contribution period applied.")
        if deadline.rejected_payment:
            notes.append("Rejected or returned payment does not extend the statutory due date.")
        obligations.append(
            TaxObligation(
                TaxObligationType.PAYDAY_SUPER, entry.payday.isoformat(), deadline.due_date,
                deadline.due_date, cash_date, amount, "AU", deadline.as_at,
                deadline.source_citation, deadline.source_url, deadline.statutory_breach_risk, " ".join(notes),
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
            raise ValueError(f"unknown jurisdiction {entry.jurisdiction!r}; expected one of {JURISDICTIONS}")
        nominal = payroll_tax_due_rule(key)(entry.month.end_time.date())
        due = _roll_payroll_tax_public_holiday(nominal, key)
        obligations.append(
            TaxObligation(
                TaxObligationType.PAYROLL_TAX, str(entry.month), nominal, due, due, amount,
                key, as_at, f"{key} payroll tax monthly lodgment due-date rules",
                str(due_rules_data[key]["source_url"]),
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
        obligations.append(
            TaxObligation(
                TaxObligationType.COMPANY_TAX, f"{entry.income_year - 1}-{entry.income_year % 100:02d}",
                nominal, due, due, amount, "AU", max(recorded[entry.income_year].values()),
                citation, _ATO_COMPANY_TAX_URL,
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
                TaxObligationType.FBT_RETURN, str(entry.fbt_year), nominal, due, due,
                amount, "AU", as_at, citation, _ATO_FBT_URL,
            )
        )
    return obligations


def _fbt_instalment_dates(entry: FbtInstalmentEntry) -> tuple[date, date]:
    if not isinstance(entry.quarter_end, pd.Period) or entry.quarter_end.freqstr != "M":
        raise ValueError("fbt_instalment quarter_end must be a monthly pandas.Period")
    if entry.quarter_end.month not in (3, 6, 9, 12):
        raise ValueError(
            f"fbt_instalment quarter_end must end a quarter (March, June, September or December), "
            f"got {entry.quarter_end}"
        )
    channel = LodgmentChannel(entry.channel)
    if entry.december_agent_date and entry.deferred_bas_payer:
        raise ValueError("december_agent_date cannot apply to a deferred BAS payer, which lodges no monthly GST")
    if entry.december_agent_date and channel is not LodgmentChannel.AGENT:
        raise ValueError("december_agent_date applies only with the AGENT channel")
    if channel is not LodgmentChannel.ORIGINAL and not entry.deferred_bas_payer and not entry.december_agent_date:
        raise ValueError("a lodgment channel applies only to a deferred BAS payer, or with december_agent_date")
    if entry.deferred_bas_payer:
        return (
            quarterly_bas_nominal_due_date(entry.quarter_end, channel),
            quarterly_bas_due_date(entry.quarter_end, channel),
        )
    return (
        monthly_activity_statement_nominal_due_date(entry.quarter_end, december_agent_date=entry.december_agent_date),
        monthly_activity_statement_due_date(entry.quarter_end, december_agent_date=entry.december_agent_date),
    )


def _fbt_instalment_obligations(entries: Sequence[FbtInstalmentEntry]) -> list[TaxObligation]:
    if not entries:
        return []
    as_at: date = load_gst_bas_data()["reviewed_until"]
    citation = "Fringe Benefits Tax Assessment Act 1986 s 103; TAA 1953 s 8AAZMB & Sch 1 s 388-52"
    obligations: list[TaxObligation] = []
    for entry in entries:
        amount = _require_finite_amount(entry.amount, "fbt_instalment amount")
        nominal, due = _fbt_instalment_dates(entry)
        obligations.append(
            TaxObligation(
                TaxObligationType.FBT_INSTALMENT, str(entry.quarter_end.asfreq("Q-JUN")),
                nominal, due, due, amount, "AU", as_at, citation, _ATO_BAS_URL,
            )
        )
    return obligations


def _collect_obligations(inputs: TaxOverlayInputs, calendar: BusinessCalendar | None) -> list[TaxObligation]:
    obligations = (
        _bas_obligations(inputs.bas_net_gst, inputs.gst_assumptions)
        + _payg_withholding_obligations(inputs.payg_withholding)
        + _payg_instalment_obligations(inputs.payg_instalments)
        + _payday_super_obligations(inputs.payday_super, calendar)
        + _payroll_tax_obligations(inputs.payroll_tax)
        + _company_tax_obligations(inputs.company_tax)
        + _fbt_return_obligations(inputs.fbt_returns)
        + _fbt_instalment_obligations(inputs.fbt_instalments)
    )
    obligations.sort(
        key=lambda item: (item.due_date, item.cash_date, item.obligation_type.value, item.period_label, item.jurisdiction)
    )
    return obligations


def build_tax_cashflow_overlay(
    operating_cashflow: pd.Series,
    inputs: TaxOverlayInputs | None = None,
    *,
    opening_cash: float = 0.0,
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
    all_obligations = _collect_obligations(inputs or TaxOverlayInputs(), calendar)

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
    "PaygInstalmentInput",
    "PaygWithholdingEntry",
    "PayrollTaxEntry",
    "TaxCashflowOverlay",
    "TaxObligation",
    "TaxObligationType",
    "TaxOverlayInputs",
    "build_tax_cashflow_overlay",
    "payday_super_deadline",
]
