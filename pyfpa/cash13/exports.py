# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""A 13-week cash forecast config derived from accounting exports.

Opening cash is the sum of named bank accounts in a balance sheet export, which
``read_xero_report`` reads in either of its layouts, as at the date the report
layout prints or, for a flat export that prints none, the date the caller
supplies; either must be the day before the window. Each line of an aged
receivables or aged payables export becomes one receipt or payment in the week
of its due date (or by conditional customer median days-late when paid-invoice
history is supplied). The balance of named BAS accounts is settled on the
quarterly or monthly BAS due date in ``pyfpa.au.gst``; optional separate
``paygw_accounts`` settle opening PAYG withholding via ``pyfpa.au.paygw``.
Optional payroll and loan schedules add recurring wages, Payday Super, forecast
PAYG withholding and loan repayments.

Named receivables or payables control accounts are compared with the aged
listings, and a difference is a note on the config, so the briefing and the
workbook show it.

Nothing is guessed: a heading the reader cannot find, a cell it cannot read or
an account the balance sheet does not hold is an error that names it. Every
choice the derivation makes is returned as a sentence in ``assumptions`` and
written at the head of the YAML file.
"""

from __future__ import annotations

import csv
from collections.abc import Iterable, Mapping, Sequence
from datetime import date, datetime, timedelta
from decimal import ROUND_HALF_EVEN, Context, Decimal, localcontext
from math import isfinite
from pathlib import Path
from typing import Any, Literal

import pandas as pd
import yaml

from pyfpa.au.gst import (
    BasCycle,
    GstAssumptions,
    LodgmentChannel,
    monthly_activity_statement_due_date,
    quarterly_bas_due_date,
)
from pyfpa.au.paygw import paygw_due_rule
from pyfpa.cash13.receivables import (
    FALLBACK_REASON_INSUFFICIENT_HISTORY,
    predicted_receipt_flows,
    predicted_receipts,
)
from pyfpa.cash13.schedules import (
    LoanSchedule,
    PayrollSchedule,
    load_loan_schedules,
    load_payroll_schedules,
    loan_schedule_flows,
    paid_before_opening_notes,
    parse_loan_schedules,
    parse_payroll_schedules,
    payroll_schedule_flows,
)
from pyfpa.cash13.schemas import Cash13Config, WeeklyFlow
from pyfpa.io.pl_csv import _parse_amount
from pyfpa.io.xero_au import XeroReport, printed_day, read_xero_report

# Accepted headings for each field an aged export must carry, compared without
# case, underscores or repeated spaces. Other columns (ageing buckets, a
# reference) are left unread.
AGED_HEADINGS = {
    "contact": ("contact", "customer", "supplier"),
    "number": ("invoice number", "invoice", "bill number", "bill"),
    "due date": ("due date",),
    "amount due": ("amount due", "balance due", "due", "outstanding"),
}
INVOICE_DATE_HEADINGS = ("invoice date", "issue date", "issued on")
_DATE_FORMATS = ("%Y-%m-%d", "%d/%m/%Y")
_NOT_DERIVED = ("Payroll, super guarantee and other recurring costs are not derived: these exports do not "
                "date them, so add them to the config before relying on the forecast.")


# Float spellings span 309 integer and 324 fractional places. Even a full
# 64-bit sequence can add at most 19 digits before cancellation.
_EXACT = Context(prec=309 + 324 + 19)


def _exact_sum(amounts: Iterable[float]) -> Decimal:
    """The sum of amounts as written (``Decimal(str(x))``), so cent amounts stay on the cent."""
    with localcontext(_EXACT):
        return sum((Decimal(str(amount)) for amount in amounts), Decimal(0))


def _finite_float(value: Decimal, label: str) -> float:
    number = float(value)
    if not isfinite(number):
        raise ValueError(f"{label} must be finite")
    return number


def _heading(text: str) -> str:
    return " ".join(text.replace("_", " ").split()).casefold()


def _parse_date(text: str, where: str, label: str) -> date:
    for layout in _DATE_FORMATS:
        try:
            return datetime.strptime(text.strip(), layout).date()
        except ValueError:
            continue
    raise ValueError(f"{where}: {label} {text!r} is not YYYY-MM-DD or DD/MM/YYYY")


def _optional_column(headings: list[str], field: str, accepted: tuple[str, ...], filename: str) -> int | None:
    found = [i for i, heading in enumerate(headings) if heading in accepted]
    if len(found) > 1:
        raise ValueError(
            f"{filename} has {len(found)} {field!r} columns: {', '.join(headings[i] for i in found)}; keep one"
        )
    return found[0] if found else None


def _aged_columns(headings: list[str], filename: str, *, require_invoice_date: bool) -> dict[str, int]:
    columns: dict[str, int] = {}
    for field, accepted in AGED_HEADINGS.items():
        index = _optional_column(headings, field, accepted, filename)
        if index is None:
            raise ValueError(f"{filename} has no {field!r} column; accepted headings: {', '.join(accepted)}")
        columns[field] = index
    inv_index = _optional_column(headings, "invoice date", INVOICE_DATE_HEADINGS, filename)
    if inv_index is not None:
        columns["invoice date"] = inv_index
    elif require_invoice_date:
        raise ValueError(
            f"{filename} has no 'invoice date' column; accepted headings: {', '.join(INVOICE_DATE_HEADINGS)}"
        )
    return columns


def _parse_aged_row(
    row: list[str],
    columns: dict[str, int],
    heading_count: int,
    where: str,
    numbers: set[tuple[str, str]],
    *,
    require_invoice_date: bool = False,
) -> dict[str, Any]:
    if len(row) != heading_count:
        raise ValueError(f"{where}: {len(row)} fields under {heading_count} headings")
    cells = {field: row[i].strip() for field, i in columns.items()}
    blank = [
        field for field, cell in cells.items()
        if not cell and (require_invoice_date or field != "invoice date")
    ]
    if blank:
        raise ValueError(f"{where}: no {', '.join(blank)}; remove title and total rows")
    try:
        amount = _parse_amount(cells["amount due"])
    except ValueError:
        raise ValueError(f"{where}: amount due {cells['amount due']!r} is not a number") from None
    if amount <= 0:
        raise ValueError(
            f"{where}: amount due {cells['amount due']!r} is not above 0; "
            "apply credit notes to their invoices before exporting"
        )
    key = (cells["contact"], cells["number"])
    if key in numbers:
        raise ValueError(f"{where}: {cells['number']!r} from {cells['contact']!r} appears twice")
    numbers.add(key)
    due = _parse_date(cells["due date"], where, "due date")
    entry: dict[str, Any] = {"contact": cells["contact"], "number": cells["number"], "due": due, "amount": amount}
    if cells.get("invoice date"):
        issued = _parse_date(cells["invoice date"], where, "invoice date")
        if due < issued:
            raise ValueError(f"{where}: due date {due.isoformat()} precedes invoice date {issued.isoformat()}")
        entry["issued"] = issued
    return entry


def read_aged_export(path: str | Path, *, require_invoice_date: bool = False) -> list[dict[str, Any]]:
    """One {contact, number, due, amount[, issued]} per line of an aged receivables or payables CSV."""
    path = Path(path)
    with path.open(newline="", encoding="utf-8-sig") as handle:
        # Strict, so a stray quote is an error rather than a field that swallows the rows after it.
        reader = csv.reader(handle, strict=True)
        try:
            records = [(reader.line_num, row) for row in reader]
        except csv.Error as exc:
            raise ValueError(f"{path.name} line {reader.line_num}: {exc}") from None
    headings = [_heading(cell) for cell in (records[0][1] if records else [])]
    columns = _aged_columns(headings, path.name, require_invoice_date=require_invoice_date)
    # A bill number is unique only within its contact: 2 suppliers may both send INV-0012.
    numbers: set[tuple[str, str]] = set()
    return [
        _parse_aged_row(
            row, columns, len(headings), f"{path.name} line {line_num}", numbers,
            require_invoice_date=require_invoice_date,
        )
        for line_num, row in records[1:]
        if any(cell.strip() for cell in row)
    ]


_PAID_INVOICE_COLUMNS = ("invoice", "customer", "issued_on", "due_on", "amount")
_PAID_RECEIPT_COLUMNS = ("invoice", "received_on", "amount")


def _read_paid_history_csv(path: str | Path, used: tuple[str, ...]) -> pd.DataFrame:
    """Read a paid history CSV strictly, keeping ISO date strings intact. No `used` column may repeat."""
    path = Path(path)
    with path.open(newline="", encoding="utf-8-sig") as handle:
        reader = csv.reader(handle, strict=True)
        try:
            records = [(reader.line_num, row) for row in reader]
        except csv.Error as exc:
            raise ValueError(f"{path.name} line {reader.line_num}: {exc}") from None
    if not records:
        raise ValueError(f"{path.name} is empty")
    headers = [cell.strip() for cell in records[0][1]]
    if repeated := [name for name in used if headers.count(name) > 1]:
        raise ValueError(f"{path.name} has multiple {repeated[0]} columns")
    rows: list[list[str]] = []
    for line_num, row in records[1:]:
        if not any(cell.strip() for cell in row):
            continue
        if len(row) != len(headers):
            raise ValueError(f"{path.name} line {line_num}: {len(row)} fields under {len(headers)} headings")
        rows.append([cell.strip() for cell in row])
    return pd.DataFrame(rows, columns=headers)


def _balance_with_identities(
    report: XeroReport, keys: list[str], label: str
) -> tuple[Decimal, set[tuple[str, str]]]:
    """The sum and resolved (code, account) identities of the balance sheet rows each key names."""
    taken: set[tuple[str, str]] = set()
    for key in keys:
        identities = {(row.code, row.account) for row in report.rows if key in (row.code, row.account)}
        if not identities:
            raise ValueError(f"{label} {key!r} is not an account code or name in the balance sheet export")
        if len(identities) > 1:
            raise ValueError(f"{label} {key!r} names {len(identities)} accounts: {sorted(identities)}")
        if identities & taken:
            raise ValueError(f"{label} {key!r} names an account already listed")
        taken |= identities
    return _exact_sum(row.amount for row in report.rows if (row.code, row.account) in taken), taken


def _require_disjoint(left: set[tuple[str, str]], right: set[tuple[str, str]], names: str) -> None:
    if overlap := left & right:
        raise ValueError(f"accounts cannot appear in both {names}: {sorted(overlap)}")


def _balance_date(report: XeroReport, window_start: date, supplied: date | None) -> str:
    """Where the balance sheet's date comes from, refusing a date that is not the day before window_start."""
    required = window_start - timedelta(days=1)
    if report.period:
        parts = report.period.split()
        if len(parts) != 3:
            raise ValueError(f"the balance sheet export is headed {report.period!r}, a period rather than a day; "
                             f"export it as at {required.isoformat()}")
        # read_xero_report admits only day, English month name and year here.
        try:
            stated = printed_day(report.period)
        except ValueError:
            raise ValueError(f"the balance sheet export is headed {report.period!r}, which is not a date") from None
        if supplied is not None and supplied != stated:
            raise ValueError(f"balance_sheet_date {supplied.isoformat()} conflicts with the balance sheet export, "
                             f"which is as at {stated.isoformat()}")
        origin = "the date the export prints"
    elif supplied is None:
        raise ValueError("the balance sheet export prints no date; give balance_sheet_date (--balance-sheet-date), "
                         f"the day its balances are as at, which must be {required.isoformat()}, the day before "
                         "window_start")
    else:
        stated, origin = supplied, "supplied as balance_sheet_date; the export prints no date"
    if stated != required:
        raise ValueError(f"the balance sheet is as at {stated.isoformat()}, but a window starting "
                         f"{window_start.isoformat()} needs balances as at {required.isoformat()}")
    return f"as at {stated.isoformat()} ({origin}), the day before window_start"


def _flows(path: str | Path | None, start: date, weeks: int, kind: str,
           verb: str) -> tuple[list[WeeklyFlow], str, Decimal | None]:
    """Flows in the week of each due date, overdue lines in week 1, and the sentence saying so."""
    if path is None:
        return [], f"No aged {kind} export was given, so the config holds none.", None
    lines = read_aged_export(path)
    flows: list[WeeklyFlow] = []
    overdue: list[float] = []
    later: list[float] = []
    for line in lines:
        week = max((line["due"] - start).days, 0) // 7 + 1
        if week > weeks:
            later.append(line["amount"])
            continue
        if line["due"] < start:
            overdue.append(line["amount"])
        flows.append(WeeklyFlow(name=f"{line['number']} {line['contact']} (due {line['due'].isoformat()})",
                                amount=line["amount"], start_week=week))
    sentence = (f"Of the {len(lines)} {kind}: {len(flows) - len(overdue)} {verb} in full in the week due, "
                f"{len(overdue)} overdue ({_exact_sum(overdue):.2f}) {verb} in week 1 and "
                f"{len(later)} due after week {weeks} ({_exact_sum(later):.2f}) left out.")
    return flows, sentence, _exact_sum(line["amount"] for line in lines)


def _round_cents(value: Decimal) -> Decimal:
    with localcontext(_EXACT):
        rounded = value.quantize(Decimal("0.01"), rounding=ROUND_HALF_EVEN)
    return Decimal("0.00") if rounded == 0 else rounded


def _compare_with_ledger(report: XeroReport, accounts: list[str] | None, listed: Decimal | None, kind: str,
                         balance_date: date) -> tuple[str, bool] | None:
    """What comparing an aged listing with its control accounts found, and whether the 2 differ."""
    if listed is None:
        return None
    if not accounts:
        return (f"The aged {kind} were not compared with the ledger, because no {kind} control account was named.",
                False)
    ledger, _ = _balance_with_identities(report, accounts, f"{kind} account")
    if kind == "payables" and ledger:
        ledger = ledger.copy_negate()
    listed_cents = _round_cents(listed)
    ledger_cents = _round_cents(ledger)
    with localcontext(_EXACT):
        gap = listed_cents - ledger_cents
    named = f"the balance of {', '.join(accounts)} as at {balance_date.isoformat()}"
    if gap == 0:
        return f"The aged {kind} total {listed_cents:.2f}, which agrees with {named}.", False
    direction = "higher" if gap > 0 else "lower"
    return (f"The aged {kind} total {listed_cents:.2f}, but {named} is {ledger_cents:.2f}. The listing is "
            f"{gap.copy_abs():.2f} {direction}: find the difference before relying on the "
            "forecast.", True)


def _open_invoices_frame(lines: list[dict[str, Any]]) -> pd.DataFrame:
    return pd.DataFrame(
        [
            {
                "invoice": line["number"],
                "customer": line["contact"],
                "issued_on": line["issued"].isoformat(),
                "due_on": line["due"].isoformat(),
                "amount": line["amount"],
            }
            for line in lines
        ],
        columns=["invoice", "customer", "issued_on", "due_on", "amount"],
    )


def _prediction_assumptions(total_lines: int, summary: dict[str, Any], weeks: int) -> list[str]:
    assumptions = [
        (
            f"Of the {total_lines} receivables (predicted from completed-payment history by conditional days-late "
            f"median; excludes unpaid/censored historical invoices): {summary['customer_predicted_count']} from "
            f"customer history, {summary['pooled_predicted_count']} from pooled history, "
            f"{summary['fallback_receipt_count']} due-date fallback ({summary['fallback_receipt_amount']:.2f}) and "
            f"{summary['after_window_count']} expected after week {weeks} left out."
        )
    ]
    if summary["fallback_receipt_count"] > 0:
        assumptions.append(
            f"Receivables fallback assumption ({summary['fallback_reason']}): "
            f"{summary['fallback_receipt_count']} invoice(s) totalling {summary['fallback_receipt_amount']:.2f} "
            "lacked 6 conditional paid observations and are placed on their due date (or week 1 if already "
            "overdue) as a cashflow assumption rather than a statistical prediction."
        )
    if summary["excluded_future_clearances"] > 0:
        assumptions.append(
            f"Paid-history cutoff ({summary['paid_history_cutoff']}): "
            f"{summary['excluded_future_clearances']} paid invoice(s) fully cleared after "
            f"{summary['paid_history_cutoff']} were excluded from training history."
        )
    return assumptions


def _predicted_receivables_flows(
    receivables: str | Path,
    paid_invoices: str | Path,
    paid_receipts: str | Path,
    window_start: date,
    weeks: int,
) -> tuple[list[WeeklyFlow], dict[str, Any], list[str], Decimal]:
    """Predict open receivables receipt weeks from paid history using conditional days-late medians."""
    lines = read_aged_export(receivables, require_invoice_date=True)
    invoices_df = _read_paid_history_csv(paid_invoices, _PAID_INVOICE_COLUMNS)
    if "due_on" not in invoices_df.columns:
        raise ValueError("paid_invoices needs a due_on column for days-late receipt prediction")
    receipts_df = _read_paid_history_csv(paid_receipts, _PAID_RECEIPT_COLUMNS)
    predicted = predicted_receipts(invoices_df, receipts_df, _open_invoices_frame(lines), window_start, weeks)
    flows = predicted_receipt_flows(predicted)
    fallbacks = predicted[predicted["fallback_reason"].notna()]
    fallback_count = int(len(fallbacks))
    summary = {
        "mode": "days_late",
        "paid_history_cutoff": predicted.attrs["paid_history_cutoff"],
        "eligible_paid_count": int(predicted.attrs["eligible_paid_count"]),
        "excluded_future_clearances": int(predicted.attrs["excluded_future_clearances"]),
        "customer_predicted_count": int((predicted["basis"] == "customer").sum()),
        "pooled_predicted_count": int((predicted["basis"] == "all customers").sum()),
        "after_window_count": int(predicted["week"].isna().sum()),
        "fallback_receipt_count": fallback_count,
        "fallback_receipt_amount": _finite_float(_exact_sum(fallbacks["amount"]), "fallback receipts total"),
        "fallback_reason": FALLBACK_REASON_INSUFFICIENT_HISTORY if fallback_count > 0 else None,
    }
    return flows, summary, _prediction_assumptions(len(lines), summary, weeks), _exact_sum(
        line["amount"] for line in lines
    )


def _bas_monthly(
    accounts: list[str],
    balance_date: date,
    payable: Decimal,
    window_start: date,
    weeks: int,
    gst_assumptions: GstAssumptions,
) -> tuple[dict[str, Any], WeeklyFlow | None, str]:
    month = pd.Period(balance_date, freq="M")
    if balance_date != month.end_time.date():
        raise ValueError(
            f"monthly BAS accounts need a balance sheet at a month end; {balance_date.isoformat()} is not one, "
            "so its BAS balance would mix 2 months")
    due = monthly_activity_statement_due_date(month, december_agent_date=gst_assumptions.december_agent_date)
    week = (due - window_start).days // 7 + 1
    inside = week <= weeks
    amount = _finite_float(payable, "BAS balance")
    bas: dict[str, Any] = {
        "period_end": balance_date.isoformat(),
        "due_date": due.isoformat(),
        "amount": amount,
        "week": week if inside else None,
    }
    flow = (
        WeeklyFlow(name=f"BAS month ending {balance_date.isoformat()}", amount=abs(amount), start_week=week)
        if payable and inside
        else None
    )
    if not payable:
        return bas, flow, (
            f"The balance of {', '.join(accounts)} is nil, so no monthly BAS is paid or refunded for "
            f"the month ending {balance_date.isoformat()}."
        )
    settled = "paid" if payable > 0 else "refunded and banked"
    due_desc = (
        f"its December agent due date {due.isoformat()}"
        if gst_assumptions.december_agent_date and month.month == 12
        else f"its monthly due date {due.isoformat()}"
    )
    sentence = (
        f"The balance of {', '.join(accounts)} is the monthly BAS for the month ending "
        f"{balance_date.isoformat()}, {settled} on {due_desc}"
        + ("." if inside else f", after week {weeks}, so it is left out.")
    )
    return bas, flow, sentence


def _bas_quarterly(
    accounts: list[str],
    balance_date: date,
    payable: Decimal,
    window_start: date,
    weeks: int,
    gst_assumptions: GstAssumptions,
) -> tuple[dict[str, Any], WeeklyFlow | None, str]:
    quarter_end = pd.Period(balance_date, freq="Q-JUN").asfreq("M", how="end")
    if balance_date != quarter_end.end_time.date():
        raise ValueError(
            f"BAS accounts need a balance sheet at a quarter end; {balance_date.isoformat()} is not one, "
            "so its BAS balance would mix 2 quarters")
    due = quarterly_bas_due_date(quarter_end, gst_assumptions.lodgment_channel)
    week = (due - window_start).days // 7 + 1
    inside = week <= weeks
    amount = _finite_float(payable, "BAS balance")
    bas: dict[str, Any] = {
        "quarter_end": balance_date.isoformat(),
        "due_date": due.isoformat(),
        "amount": amount,
        "week": week if inside else None,
    }
    flow = (
        WeeklyFlow(name=f"BAS quarter ending {balance_date.isoformat()}", amount=abs(amount), start_week=week)
        if payable and inside
        else None
    )
    if not payable:
        return bas, flow, (
            f"The balance of {', '.join(accounts)} is nil, so no BAS is paid or refunded for "
            f"the quarter ending {balance_date.isoformat()}."
        )
    settled = "paid" if payable > 0 else "refunded and banked"
    due_phrase = (
        f"its original due date {due.isoformat()}, the earliest the rule allows"
        if gst_assumptions.lodgment_channel is LodgmentChannel.ORIGINAL
        else f"its {gst_assumptions.lodgment_channel.value} lodgment due date {due.isoformat()}"
    )
    sentence = (
        f"The balance of {', '.join(accounts)} is the quarterly BAS for the quarter ending "
        f"{balance_date.isoformat()}, {settled} on {due_phrase}"
        + ("." if inside else f", after week {weeks}, so it is left out.")
    )
    return bas, flow, sentence


def _bas(
    report: XeroReport,
    accounts: list[str],
    window_start: date,
    weeks: int,
    gst_assumptions: GstAssumptions,
    bank_identities: set[tuple[str, str]],
) -> tuple[dict[str, Any], WeeklyFlow | None, str, set[tuple[str, str]]]:
    """The BAS owed on the balance sheet date, its flow when the window holds one, and the sentence saying so."""
    balance_date = window_start - timedelta(days=1)
    raw_total, identities = _balance_with_identities(report, accounts, "BAS account")
    _require_disjoint(bank_identities, identities, "bank_accounts and bas_accounts")
    payable = raw_total.copy_negate() if raw_total else Decimal(0)
    builder = _bas_monthly if gst_assumptions.bas_cycle is BasCycle.MONTHLY else _bas_quarterly
    bas, flow, sentence = builder(accounts, balance_date, payable, window_start, weeks, gst_assumptions)
    return bas, flow, sentence, identities


def _opening_paygw_sentence(
    accounts: list[str],
    balance_date: date,
    payable: Decimal,
    due: date,
    paygw_withholder: str,
    weeks: int,
    inside: bool,
) -> str:
    if not payable:
        return (
            f"The balance of {', '.join(accounts)} is nil, so no opening PAYG withholding is paid or refunded "
            f"as at {balance_date.isoformat()}."
        )
    settled = "paid" if payable > 0 else "refunded and banked"
    return (
        f"The balance of {', '.join(accounts)} is opening PAYG withholding as at {balance_date.isoformat()}, "
        f"{settled} on {due.isoformat()} ({paygw_withholder} withholder)"
        + ("." if inside else f", after week {weeks}, so it is left out.")
        + " Assumes the opening balance represents the current withholding period with no prior-period arrears."
    )


def _opening_paygw(
    report: XeroReport,
    accounts: list[str],
    window_start: date,
    weeks: int,
    paygw_withholder: Literal["small", "medium"] | None,
    deferred_bas_payer: bool,
    gst_assumptions: GstAssumptions,
    existing_identities: tuple[set[tuple[str, str]], set[tuple[str, str]]],
) -> tuple[dict[str, Any], WeeklyFlow | None, str]:
    """Opening PAYG withholding balance settled via statutory PAYGW due-date rules."""
    if paygw_withholder is None:
        raise ValueError("paygw_accounts requires paygw_withholder ('small' or 'medium')")
    bas_identities, bank_identities = existing_identities
    raw_total, identities = _balance_with_identities(report, accounts, "PAYGW account")
    _require_disjoint(bas_identities, identities, "bas_accounts and paygw_accounts")
    _require_disjoint(bank_identities, identities, "bank_accounts and paygw_accounts")
    balance_date = window_start - timedelta(days=1)
    payable = raw_total.copy_negate() if raw_total else Decimal(0)
    due = paygw_due_rule(
        paygw_withholder,
        deferred_bas_payer=deferred_bas_payer,
        channel=gst_assumptions.lodgment_channel,
        december_agent_date=gst_assumptions.december_agent_date,
    )(balance_date)
    week = (due - window_start).days // 7 + 1
    inside = week <= weeks
    amount = _finite_float(payable, "PAYGW balance")
    paygw: dict[str, Any] = {
        "as_at": balance_date.isoformat(),
        "due_date": due.isoformat(),
        "amount": amount,
        "week": week if inside else None,
    }
    flow = (
        WeeklyFlow(
            name=f"Opening PAYG withholding as at {balance_date.isoformat()} (due {due.isoformat()})",
            amount=abs(amount),
            start_week=week,
        )
        if payable and inside
        else None
    )
    sentence = _opening_paygw_sentence(accounts, balance_date, payable, due, paygw_withholder, weeks, inside)
    return paygw, flow, sentence


def _not_derived_assumption(*, has_payroll: bool, has_loans: bool) -> str:
    if not has_payroll and not has_loans:
        return _NOT_DERIVED
    if has_payroll and not has_loans:
        return ("Loan repayments and other unscheduled recurring costs are not derived: add them to the config "
                "before relying on the forecast.")
    if not has_payroll and has_loans:
        return ("Payroll, super guarantee and other unscheduled recurring costs are not derived: add them to the "
                "config before relying on the forecast.")
    return ("Other unscheduled recurring costs (such as rent, utilities and subscriptions) are not derived: "
            "add them to the config before relying on the forecast.")


def cash13_config_from_exports(
    *,
    balance_sheet: str | Path,
    bank_accounts: list[str],
    window_start: date,
    receivables: str | Path | None = None,
    payables: str | Path | None = None,
    bas_accounts: list[str] | None = None,
    weeks: int = 13,
    balance_sheet_date: date | None = None,
    bas_cycle: BasCycle | str = BasCycle.QUARTERLY,
    lodgment_channel: LodgmentChannel | str = LodgmentChannel.ORIGINAL,
    december_agent_date: bool = False,
    paygw_accounts: list[str] | None = None,
    paygw_withholder: Literal["small", "medium"] | None = None,
    deferred_bas_payer: bool = False,
    payroll: str | Path | Sequence[PayrollSchedule | Mapping[str, Any]] | None = None,
    loans: str | Path | Sequence[LoanSchedule | Mapping[str, Any]] | None = None,
    paid_invoices: str | Path | None = None,
    paid_receipts: str | Path | None = None,
    receivables_accounts: list[str] | None = None,
    payables_accounts: list[str] | None = None,
) -> tuple[Cash13Config, dict[str, Any]]:
    """The config and a JSON-ready summary whose ``assumptions`` state each choice, balances as at window_start - 1.

    The balance sheet's date is the one its report layout prints, or ``balance_sheet_date`` for a flat
    export, which prints none; either must be the day before window_start.
    """
    if not bank_accounts:
        raise ValueError("name at least one bank account in the balance sheet export")
    if not isinstance(december_agent_date, bool):
        raise ValueError("december_agent_date must be a boolean")
    if not isinstance(deferred_bas_payer, bool):
        raise ValueError("deferred_bas_payer must be a boolean")
    gst_assumptions = GstAssumptions(
        bas_cycle=BasCycle(bas_cycle),
        lodgment_channel=LodgmentChannel(lodgment_channel),
        december_agent_date=december_agent_date,
    )
    if gst_assumptions.bas_cycle is BasCycle.MONTHLY and deferred_bas_payer:
        raise ValueError("deferred_bas_payer cannot be True with a monthly BAS cycle")
    if (paid_invoices is None) != (paid_receipts is None):
        raise ValueError("paid_invoices and paid_receipts must be supplied together")
    if paid_invoices is not None and receivables is None:
        raise ValueError("paid_invoices and paid_receipts require a receivables export")
    for accounts, path, kind in (
        (receivables_accounts, receivables, "receivables"),
        (payables_accounts, payables, "payables"),
    ):
        if accounts:
            if any(not name.strip() for name in accounts):
                raise ValueError(f"{kind}_accounts cannot contain an empty or blank account code or name")
            if path is None:
                raise ValueError(f"{kind}_accounts needs an aged {kind} export to compare")

    report = read_xero_report(balance_sheet)
    as_at = _balance_date(report, window_start, balance_sheet_date)
    bank_total, bank_identities = _balance_with_identities(report, bank_accounts, "bank account")
    opening_cash = _finite_float(bank_total, "opening cash")
    assumptions = [
        f"Opening cash is the balance sheet total of {', '.join(bank_accounts)} {as_at}.",
        f"The forecast runs {weeks} weeks from {window_start.isoformat()}, with no facility limit and no "
        "headroom buffer; set facility_limit and headroom_buffer in the config if the business has them.",
        "Aged export due dates are read as YYYY-MM-DD or day first (DD/MM/YYYY).",
    ]
    receipts: list[WeeklyFlow] = []
    disbursements: list[WeeklyFlow] = []
    receivables_prediction: dict[str, Any] | None = None
    receivables_total: Decimal | None
    if paid_invoices is not None and paid_receipts is not None and receivables is not None:
        derived_receipts, receivables_prediction, pred_assumptions, receivables_total = _predicted_receivables_flows(
            receivables, paid_invoices, paid_receipts, window_start, weeks
        )
        receipts.extend(derived_receipts)
        assumptions.extend(pred_assumptions)
    else:
        derived_receipts, rec_sentence, receivables_total = _flows(
            receivables, window_start, weeks, "receivables", "received"
        )
        receipts.extend(derived_receipts)
        assumptions.append(rec_sentence)

    derived_payables, pay_sentence, payables_total = _flows(payables, window_start, weeks, "payables", "paid")
    disbursements.extend(derived_payables)
    assumptions.append(pay_sentence)

    bas: dict[str, Any] | None = None
    bas_identities: set[tuple[str, str]] = set()
    no_bas_index: int | None = None
    if bas_accounts:
        bas, flow, sentence, bas_identities = _bas(
            report, bas_accounts, window_start, weeks, gst_assumptions, bank_identities,
        )
        if flow is not None:
            (disbursements if bas["amount"] > 0 else receipts).append(flow)
        assumptions.append(sentence)
    else:
        no_bas_index = len(assumptions)
        assumptions.append("")

    paygw: dict[str, Any] | None = None
    if paygw_accounts:
        paygw, paygw_flow, paygw_sentence = _opening_paygw(
            report,
            paygw_accounts,
            window_start,
            weeks,
            paygw_withholder,
            deferred_bas_payer,
            gst_assumptions,
            (bas_identities, bank_identities),
        )
        if paygw_flow is not None:
            (disbursements if paygw["amount"] > 0 else receipts).append(paygw_flow)
        assumptions.append(paygw_sentence)

    payroll_summary: dict[str, Any] | None = None
    if payroll is not None:
        payroll_schedules = (
            load_payroll_schedules(payroll)
            if isinstance(payroll, (str, Path))
            else parse_payroll_schedules(payroll)
        )
        payroll_flows, payroll_summary, payroll_assumptions = payroll_schedule_flows(
            payroll_schedules,
            window_start,
            weeks,
            paygw_withholder=paygw_withholder,
            deferred_bas_payer=deferred_bas_payer,
            lodgment_channel=gst_assumptions.lodgment_channel,
            december_agent_date=gst_assumptions.december_agent_date,
        )
        disbursements.extend(payroll_flows)
        assumptions.extend(payroll_assumptions)

    if no_bas_index is not None:
        has_paygw = bool(paygw_accounts) or (payroll_summary is not None and payroll_summary["payg_withholding_total"] > 0)
        assumptions[no_bas_index] = (
            "No BAS accounts were named, so the config holds no opening BAS payment."
            if has_paygw
            else "No BAS accounts were named, so the config holds no GST or PAYG payment."
        )

    loans_summary: dict[str, Any] | None = None
    if loans is not None:
        loan_schedules = (
            load_loan_schedules(loans)
            if isinstance(loans, (str, Path))
            else parse_loan_schedules(loans)
        )
        loan_flows, loans_summary, loan_sentence = loan_schedule_flows(loan_schedules, window_start, weeks)
        disbursements.extend(loan_flows)
        assumptions.append(loan_sentence)

    balance_date = window_start - timedelta(days=1)
    comparisons = [found for found in (
        _compare_with_ledger(report, receivables_accounts, receivables_total, "receivables", balance_date),
        _compare_with_ledger(report, payables_accounts, payables_total, "payables", balance_date),
    ) if found is not None]
    assumptions += [sentence for sentence, _ in comparisons]
    assumptions.append(_not_derived_assumption(has_payroll=payroll is not None, has_loans=loans is not None))
    config = Cash13Config(opening_cash=opening_cash, weeks=weeks, window_start=window_start,
                          receipts=receipts, disbursements=disbursements,
                          notes=[*(sentence for sentence, differs in comparisons if differs),
                                 *([] if payroll_summary is None else paid_before_opening_notes(
                                     payroll_summary["unresolved_due_dates"], window_start)),
                                 f"When derived from exports as at {balance_date.isoformat()}: {assumptions[-1]}"])
    summary: dict[str, Any] = {
        "opening_cash": opening_cash,
        "window_start": window_start.isoformat(),
        "weeks": weeks,
        "receipts": {
            "count": len(receipts),
            "total": _finite_float(_exact_sum(flow.amount for flow in receipts), "receipts total"),
        },
        "disbursements": {
            "count": len(disbursements),
            "total": _finite_float(_exact_sum(flow.amount for flow in disbursements), "disbursements total"),
        },
        "bas": bas,
        "assumptions": assumptions,
    }
    if paygw is not None:
        summary["paygw"] = paygw
    if payroll_summary is not None:
        summary["payroll"] = payroll_summary
    if loans_summary is not None:
        summary["loans"] = loans_summary
    if receivables_prediction is not None:
        summary["receivables_prediction"] = receivables_prediction
    return config, summary


def write_cash13_config(path: str | Path, config: Cash13Config, assumptions: list[str]) -> None:
    """Write ``config`` as YAML under a comment header of ``assumptions``, refusing an existing file."""
    path = Path(path)
    if path.suffix.lower() not in (".yaml", ".yml"):
        raise ValueError("the config must be written to a .yaml or .yml file")
    # A line break or other control character in a named account would end the comment or make the YAML unreadable.
    header = "# Derived from accounting exports. Assumptions:\n" + "".join(
        "# - " + "".join(ch if ch.isprintable() else " " for ch in text) + "\n" for text in assumptions)
    body = yaml.safe_dump(config.model_dump(mode="json", exclude_defaults=True), sort_keys=False)
    with path.open("x", encoding="utf-8", newline="\n") as handle:
        handle.write(header + body)
