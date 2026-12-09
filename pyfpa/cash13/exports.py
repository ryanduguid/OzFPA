# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""A 13-week cash forecast config derived from accounting exports.

Opening cash is the sum of named bank accounts in a balance sheet export, which
``read_xero_report`` reads in either of its layouts, as at the date the report
layout prints or, for a flat export that prints none, the date the caller
supplies; either must be the day before the window. Each line of an aged
receivables or aged payables export becomes one receipt or payment in the week
of its due date. The balance of named BAS accounts (GST, PAYG withholding, PAYG
instalments) is paid on the quarterly BAS due date in ``pyfpa.au.gst``.

Nothing is guessed: a heading the reader cannot find, a cell it cannot read or
an account the balance sheet does not hold is an error that names it. Every
choice the derivation makes is returned as a sentence in ``assumptions`` and
written at the head of the YAML file.
"""

from __future__ import annotations

import csv
from collections.abc import Iterable
from datetime import date, datetime, timedelta
from decimal import Decimal
from math import isfinite
from pathlib import Path
from typing import Any

import pandas as pd
import yaml

from pyfpa.au.gst import quarterly_bas_due_date
from pyfpa.cash13.schemas import Cash13Config, WeeklyFlow
from pyfpa.io.pl_csv import _parse_amount
from pyfpa.io.xero_au import XeroReport, printed_day, read_xero_report

# Accepted headings for each field an aged export must carry, compared without
# case, underscores or repeated spaces. Other columns (ageing buckets, the
# invoice date, a reference) are left unread.
AGED_HEADINGS = {
    "contact": ("contact", "customer", "supplier"),
    "number": ("invoice number", "invoice", "bill number", "bill"),
    "due date": ("due date",),
    "amount due": ("amount due", "balance due", "due", "outstanding"),
}
_DATE_FORMATS = ("%Y-%m-%d", "%d/%m/%Y")
_NOT_DERIVED = ("Payroll, super guarantee and other recurring costs are not derived: these exports do not "
                "date them, so add them to the config before relying on the forecast.")


def _exact_sum(amounts: Iterable[float]) -> Decimal:
    """The sum of amounts as written (``Decimal(str(x))``), so cent amounts stay on the cent."""
    return sum((Decimal(str(amount)) for amount in amounts), Decimal(0))


def _finite_float(value: Decimal, label: str) -> float:
    number = float(value)
    if not isfinite(number):
        raise ValueError(f"{label} must be finite")
    return number


def _heading(text: str) -> str:
    return " ".join(text.replace("_", " ").split()).casefold()


def _due_date(text: str, where: str) -> date:
    for layout in _DATE_FORMATS:
        try:
            return datetime.strptime(text.strip(), layout).date()
        except ValueError:
            continue
    raise ValueError(f"{where}: due date {text!r} is not YYYY-MM-DD or DD/MM/YYYY")


def read_aged_export(path: str | Path) -> list[dict[str, Any]]:
    """One {contact, number, due, amount} per line of an aged receivables or payables CSV."""
    path = Path(path)
    with path.open(newline="", encoding="utf-8-sig") as handle:
        # Strict, so a stray quote is an error rather than a field that swallows the rows after it.
        reader = csv.reader(handle, strict=True)
        try:
            records = [(reader.line_num, row) for row in reader]
        except csv.Error as exc:
            raise ValueError(f"{path.name} line {reader.line_num}: {exc}") from None
        headings = [_heading(cell) for cell in (records[0][1] if records else [])]
        columns: dict[str, int] = {}
        for field, accepted in AGED_HEADINGS.items():
            found = [i for i, heading in enumerate(headings) if heading in accepted]
            if not found:
                raise ValueError(
                    f"{path.name} has no {field!r} column; accepted headings: {', '.join(accepted)}")
            if len(found) > 1:
                raise ValueError(
                    f"{path.name} has {len(found)} {field!r} columns: "
                    f"{', '.join(headings[i] for i in found)}; keep one")
            columns[field] = found[0]
        lines: list[dict[str, Any]] = []
        # A bill number is unique only within its contact: 2 suppliers may both send INV-0012.
        numbers: set[tuple[str, str]] = set()
        for line_num, row in records[1:]:
            if not any(cell.strip() for cell in row):
                continue
            where = f"{path.name} line {line_num}"
            if len(row) != len(headings):
                raise ValueError(f"{where}: {len(row)} fields under {len(headings)} headings")
            cells = {field: row[i].strip() for field, i in columns.items()}
            blank = [field for field, cell in cells.items() if not cell]
            if blank:
                raise ValueError(f"{where}: no {', '.join(blank)}; remove title and total rows")
            try:
                amount = _parse_amount(cells["amount due"])
            except ValueError:
                raise ValueError(f"{where}: amount due {cells['amount due']!r} is not a number") from None
            if amount <= 0:
                raise ValueError(
                    f"{where}: amount due {cells['amount due']!r} is not above 0; "
                    "apply credit notes to their invoices before exporting")
            key = (cells["contact"], cells["number"])
            if key in numbers:
                raise ValueError(f"{where}: {cells['number']!r} from {cells['contact']!r} appears twice")
            numbers.add(key)
            lines.append({"contact": cells["contact"], "number": cells["number"],
                          "due": _due_date(cells["due date"], where), "amount": amount})
    return lines


def _balance(report: XeroReport, keys: list[str], label: str) -> Decimal:
    """The sum of the balance sheet rows each key names by account code or name."""
    total = Decimal(0)
    taken: set[tuple[str, str]] = set()
    for key in keys:
        rows = [row for row in report.rows if key in (row.code, row.account)]
        identities = {(row.code, row.account) for row in rows}
        if not identities:
            raise ValueError(f"{label} {key!r} is not an account code or name in the balance sheet export")
        if len(identities) > 1:
            raise ValueError(f"{label} {key!r} names {len(identities)} accounts: {sorted(identities)}")
        if identities & taken:
            raise ValueError(f"{label} {key!r} names an account already listed")
        taken |= identities
        total += _exact_sum(row.amount for row in rows)
    return total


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
           verb: str) -> tuple[list[WeeklyFlow], str]:
    """Flows in the week of each due date, overdue lines in week 1, and the sentence saying so."""
    if path is None:
        return [], f"No aged {kind} export was given, so the config holds none."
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
    return flows, sentence


def _bas(report: XeroReport, accounts: list[str], window_start: date,
         weeks: int) -> tuple[dict[str, Any], WeeklyFlow | None, str]:
    """The BAS owed on the balance sheet date, its flow when the window holds one, and the sentence saying so."""
    balance_date = window_start - timedelta(days=1)
    quarter_end = pd.Period(balance_date, freq="Q-JUN").asfreq("M", how="end")
    if balance_date != quarter_end.end_time.date():
        raise ValueError(
            f"BAS accounts need a balance sheet at a quarter end; {balance_date.isoformat()} is not one, "
            "so its BAS balance would mix 2 quarters")
    # Exact, so accounts that net to nil give nil; Decimal 0 less, so nil is 0.0 rather than -0.0.
    payable = Decimal(0) - _balance(report, accounts, "BAS account")
    due = quarterly_bas_due_date(quarter_end)
    week = (due - window_start).days // 7 + 1
    inside = week <= weeks
    amount = _finite_float(payable, "BAS balance")
    bas = {"quarter_end": balance_date.isoformat(), "due_date": due.isoformat(),
           "amount": amount, "week": week if inside else None}
    flow = None
    if payable and inside:
        flow = WeeklyFlow(name=f"BAS quarter ending {balance_date.isoformat()}", amount=abs(amount), start_week=week)
    if not payable:
        return bas, flow, (f"The balance of {', '.join(accounts)} is nil, so no BAS is paid or refunded for "
                           f"the quarter ending {balance_date.isoformat()}.")
    settled = "paid" if payable > 0 else "refunded and banked"
    sentence = (f"The balance of {', '.join(accounts)} is the quarterly BAS for the quarter ending "
                f"{balance_date.isoformat()}, {settled} on its original due date {due.isoformat()}, the earliest "
                "the rule allows" + ("." if inside else f", after week {weeks}, so it is left out."))
    return bas, flow, sentence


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
) -> tuple[Cash13Config, dict[str, Any]]:
    """The config and a JSON-ready summary whose ``assumptions`` state each choice, balances as at window_start - 1.

    The balance sheet's date is the one its report layout prints, or ``balance_sheet_date`` for a flat
    export, which prints none; either must be the day before window_start.
    """
    if not bank_accounts:
        raise ValueError("name at least one bank account in the balance sheet export")
    report = read_xero_report(balance_sheet)
    as_at = _balance_date(report, window_start, balance_sheet_date)
    opening_cash = _finite_float(_balance(report, bank_accounts, "bank account"), "opening cash")
    assumptions = [
        f"Opening cash is the balance sheet total of {', '.join(bank_accounts)} {as_at}.",
        f"The forecast runs {weeks} weeks from {window_start.isoformat()}, with no facility limit and no "
        "headroom buffer; set facility_limit and headroom_buffer in the config if the business has them.",
        "Aged export due dates are read as YYYY-MM-DD or day first (DD/MM/YYYY).",
    ]
    receipts: list[WeeklyFlow] = []
    disbursements: list[WeeklyFlow] = []
    for path, kind, verb, flows in ((receivables, "receivables", "received", receipts),
                                    (payables, "payables", "paid", disbursements)):
        derived, sentence = _flows(path, window_start, weeks, kind, verb)
        flows.extend(derived)
        assumptions.append(sentence)
    bas: dict[str, Any] | None = None
    if bas_accounts:
        bas, flow, sentence = _bas(report, bas_accounts, window_start, weeks)
        if flow is not None:
            (disbursements if bas["amount"] > 0 else receipts).append(flow)
        assumptions.append(sentence)
    else:
        assumptions.append("No BAS accounts were named, so the config holds no GST or PAYG payment.")
    assumptions.append(_NOT_DERIVED)
    config = Cash13Config(opening_cash=opening_cash, weeks=weeks, window_start=window_start,
                          receipts=receipts, disbursements=disbursements)
    summary = {
        "opening_cash": opening_cash, "window_start": window_start.isoformat(), "weeks": weeks,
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
