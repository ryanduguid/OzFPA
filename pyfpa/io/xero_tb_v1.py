# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Parser for canonical xero-tb-csv.v1 trial balance exports."""

from __future__ import annotations

import re
from datetime import date
from decimal import Decimal
from fractions import Fraction
from pathlib import Path

XERO_TB_V1_COLUMNS = (
    "ReportDate",
    "Tenant",
    "Section",
    "AccountID",
    "AccountName",
    "AccountCode",
    "Debit",
    "Credit",
    "YTDDebit",
    "YTDCredit",
)
_ISO_DATE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
_ASCII_NON_NEG = re.compile(r"^[0-9]+(?:\.[0-9]+)?$")
_PNL_SECTIONS = frozenset(
    {
        "revenue",
        "income",
        "trading income",
        "other income",
        "expenses",
        "operating expenses",
        "other expenses",
        "cost of sales",
        "direct costs",
    }
)
_BS_SECTIONS = frozenset(
    {
        "assets",
        "bank",
        "current assets",
        "non-current assets",
        "fixed assets",
        "liabilities",
        "current liabilities",
        "non-current liabilities",
        "equity",
    }
)
_MONTH_TITLES = ("Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec")


def is_xero_tb_v1_candidate(fields: list[str]) -> bool:
    return (
        tuple(fields) == XERO_TB_V1_COLUMNS
        or "YTDDebit" in fields
        or "YTDCredit" in fields
        or ("ReportDate" in fields and "AccountID" in fields)
    )


def _classify_section(section: str, line: int, path: Path) -> bool:
    folded = section.casefold()
    if folded in _PNL_SECTIONS:
        return True
    if folded in _BS_SECTIONS:
        return False
    raise ValueError(f"unrecognised xero-tb-csv.v1 Section {section!r} in row {line} of {path}")


def _parse_iso_date(raw: str, line: int, path: Path) -> date:
    if _ISO_DATE.fullmatch(raw) is None:
        raise ValueError(f"invalid xero-tb-csv.v1 ReportDate {raw!r} in row {line} of {path}")
    try:
        return date.fromisoformat(raw)
    except ValueError:
        raise ValueError(
            f"invalid xero-tb-csv.v1 ReportDate {raw!r} in row {line} of {path}"
        ) from None


def _non_neg_fraction(raw: str, col: str, line: int, path: Path) -> Fraction:
    if _ASCII_NON_NEG.fullmatch(raw) is None:
        raise ValueError(f"invalid xero-tb-csv.v1 {col} in row {line} of {path}")
    return Fraction(Decimal(raw))


def _fraction_to_float(val: Fraction, line: int, path: Path) -> float:
    try:
        out = float(val)
    except OverflowError:
        raise ValueError(f"non-finite xero-tb-csv.v1 balance in row {line} of {path}") from None
    return 0.0 if out == 0.0 else out


def _parse_row(
    raw: list[str],
    line: int,
    path: Path,
) -> tuple[date, str, str, str, str, float, tuple[Fraction, Fraction, Fraction, Fraction]]:
    if any(cell.strip() for cell in raw[len(XERO_TB_V1_COLUMNS) :]):
        raise ValueError(f"extra fields in xero-tb-csv.v1 row {line} of {path}")
    cells = [cell.strip() for cell in raw[: len(XERO_TB_V1_COLUMNS)]]
    if len(cells) < len(XERO_TB_V1_COLUMNS):
        cells.extend([""] * (len(XERO_TB_V1_COLUMNS) - len(cells)))
    date_raw, tenant, section, account_id, account_name, account_code = cells[:6]
    for col, val in (
        ("ReportDate", date_raw),
        ("Tenant", tenant),
        ("Section", section),
        ("AccountID", account_id),
        ("AccountName", account_name),
    ):
        if not val:
            raise ValueError(f"missing xero-tb-csv.v1 {col} in row {line} of {path}")
    day = _parse_iso_date(date_raw, line, path)
    is_pnl = _classify_section(section, line, path)
    dr = _non_neg_fraction(cells[6], "Debit", line, path)
    cr = _non_neg_fraction(cells[7], "Credit", line, path)
    ytd_dr = _non_neg_fraction(cells[8], "YTDDebit", line, path)
    ytd_cr = _non_neg_fraction(cells[9], "YTDCredit", line, path)
    net = (ytd_cr - ytd_dr) if is_pnl else (ytd_dr - ytd_cr)
    return day, tenant, account_id, account_code, account_name, _fraction_to_float(net, line, path), (
        dr,
        cr,
        ytd_dr,
        ytd_cr,
    )


def read_xero_tb_v1_layout(
    rows: list[list[str]],
    fields: list[str],
    lines: list[int],
    path: Path,
    *,
    tracking_comparison: bool = False,
) -> tuple[list[tuple[str, str, float]], str]:
    """Parse canonical xero-tb-csv.v1 rows into (code, account, amount) tuples and printed date."""
    if tracking_comparison:
        raise ValueError("tracking_comparison requires the standard P&L report layout")
    if tuple(fields) != XERO_TB_V1_COLUMNS:
        expected = ",".join(XERO_TB_V1_COLUMNS)
        raise ValueError(f"xero-tb-csv.v1 header must match exact column order {expected} in {path}")
    if len(rows) <= 1:
        raise ValueError(f"no rows parsed from {path}")

    seen_ids: set[str] = set()
    sum_dr = sum_cr = sum_ytd_dr = sum_ytd_cr = Fraction()
    parsed: list[tuple[str, str, float]] = []
    first_day = date.min
    first_tenant = ""

    for line, raw in zip(lines[1:], rows[1:]):
        day, tenant, account_id, code, account, amount, (dr, cr, ytd_dr, ytd_cr) = _parse_row(
            raw, line, path
        )
        if not parsed:
            first_day, first_tenant = day, tenant
        elif day != first_day:
            raise ValueError(f"multiple ReportDate values in xero-tb-csv.v1 row {line} of {path}")
        elif tenant != first_tenant:
            raise ValueError(f"multiple Tenant values in xero-tb-csv.v1 row {line} of {path}")
        if account_id in seen_ids:
            raise ValueError(f"duplicate AccountID {account_id!r} in xero-tb-csv.v1 row {line} of {path}")
        seen_ids.add(account_id)
        parsed.append((code, account, amount))
        sum_dr, sum_cr = sum_dr + dr, sum_cr + cr
        sum_ytd_dr, sum_ytd_cr = sum_ytd_dr + ytd_dr, sum_ytd_cr + ytd_cr

    if sum_dr != sum_cr:
        raise ValueError(f"xero-tb-csv.v1 movement Debit and Credit totals do not balance in {path}")
    if sum_ytd_dr != sum_ytd_cr:
        raise ValueError(f"xero-tb-csv.v1 YTD Debit and Credit totals do not balance in {path}")
    period = f"{first_day.day} {_MONTH_TITLES[first_day.month - 1]} {first_day.year}"
    return parsed, period
