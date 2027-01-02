# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""When each open invoice is likely to be paid, from how its customer has paid before.

A paid invoice's days to pay run from its issue date to the receipt that
cleared it. An open invoice already `age` days old can only be paid by a
customer who takes at least that long, so its forecast uses the customer's
paid invoices that took `age` days or more, and lands the invoice on the
nearest-rank median of them: the ceil(n / 2)-th smallest, the lower of the 2
middle values for an even count, and always a day count one of those invoices
took. With fewer than `MIN_SAMPLE` such invoices it uses every customer's paid
invoices that took `age` days or more instead, and with fewer than that again
it forecasts nothing: the invoice stays owed and its row says why. Nothing is
random, so the same records give the same forecast.

Only paid invoices count. Open invoices older than `age` will take longer
still, so a customer whose slowest invoices are still open may be forecast to
pay sooner than it will; check the oldest open invoices before relying on a date.
"""

from __future__ import annotations

from bisect import bisect_left
from collections.abc import Sequence
from datetime import date, datetime, timedelta
from typing import Literal, SupportsFloat, SupportsInt, cast

import numpy as np
import pandas as pd

from pyfpa.cash13.schemas import WeeklyFlow
from pyfpa.models.working_capital import _dates, _paid_history

# 6 is the smallest sample of independent payments whose lowest and highest
# values bracket the true median with at least 95% confidence whatever the
# distribution: the chance they miss it is at most 2 x 0.5^n, 3.1% at 6 and
# 6.3% at 5. It sets how much history a median needs, not how close a forecast
# date will be.
MIN_SAMPLE = 6
PERCENTILE = 50
FORECAST_COLUMNS = ["age_days", "basis", "sample_size", "percentile", "days_to_pay", "expected_on", "week"]
DAYS_LATE_FORECAST_COLUMNS = [
    "age_days",
    "days_overdue",
    "basis",
    "sample_size",
    "percentile",
    "days_late",
    "expected_on",
    "week",
    "fallback_reason",
]
FALLBACK_REASON_INSUFFICIENT_HISTORY = "insufficient_conditional_history"

type _Measure = Literal["days_to_pay", "days_late"]
type _Sample = tuple[Literal["customer", "all customers"], int, int] | tuple[Literal["none"], int, None]

_COLUMNS: dict[_Measure, list[str]] = {"days_to_pay": FORECAST_COLUMNS, "days_late": DAYS_LATE_FORECAST_COLUMNS}


def _any_bool(values: pd.Series) -> bool:
    """True when a value is True or False, which pandas would otherwise read as the number 1 or 0."""
    return any(isinstance(value, (bool, np.bool_)) for value in values)


def _require_customers(frame: pd.DataFrame, name: str) -> None:
    if "customer" not in frame.columns:
        raise ValueError(f"{name} needs a customer column")
    if not all(isinstance(customer, str) and customer.strip() for customer in frame["customer"]):
        raise ValueError(f"every {name} row needs a customer name")


def _require_distinct_customers(names: set[str]) -> None:
    """Refuse 2 spellings of one customer, which would split its history in 2."""
    by_key: dict[str, list[str]] = {}
    for name in sorted(names):
        by_key.setdefault(" ".join(name.split()).casefold(), []).append(name)
    clashes = [spellings for spellings in by_key.values() if len(spellings) > 1]
    if clashes:
        raise ValueError(f"customer names differ only in case or spacing: {clashes}; use one spelling")


def _required_dates(frame: pd.DataFrame, column: Literal["issued_on", "due_on"], message: str) -> pd.Series:
    if frame[column].isna().any():
        raise ValueError(message)
    return _dates(frame[column], column)


def _validated_open(
    open_invoices: pd.DataFrame,
    paid: set[str],
    window_start: date,
    measure: _Measure,
) -> tuple[pd.Series, pd.Series]:
    """The open invoices' amounts and issue dates, once each row can be placed without guessing."""
    required = ["invoice", "customer", "issued_on"]
    if measure == "days_late":
        required.append("due_on")
    missing = {*required, "amount"} - set(open_invoices.columns)
    if missing:
        needed = ", ".join(required) + " and amount"
        raise ValueError(f"open_invoices needs columns {needed}; missing {sorted(missing)}")
    taken = [column for column in _COLUMNS[measure] if column in open_invoices.columns]
    if taken:
        raise ValueError(f"open_invoices already has columns {taken}, which the forecast adds; rename or drop them first")
    if not open_invoices.index.is_unique:
        # Joining the forecast on a repeated label would repeat rows and overstate the ledger.
        raise ValueError("open_invoices needs a unique index, so each invoice keeps exactly one row")
    _require_customers(open_invoices, "open_invoices")
    amounts = pd.to_numeric(open_invoices["amount"], errors="coerce")
    if _any_bool(open_invoices["amount"]) or amounts.isna().any() or not (np.isfinite(amounts) & (amounts > 0)).all():
        raise ValueError("each open_invoices amount must be a finite number above 0: the amount still owed")
    if open_invoices["invoice"].isna().any() or not all(str(invoice).strip() for invoice in open_invoices["invoice"]):
        raise ValueError("every open_invoices row needs its invoice")
    # As text, so invoice 1 and invoice '1' count as one invoice, as they read the same in each row's name.
    keys = open_invoices["invoice"].map(str)
    if keys.duplicated().any():
        raise ValueError("each invoice must appear once in open_invoices")
    both = sorted(set(keys) & paid)
    if both:
        raise ValueError(f"invoices are both paid in the history and open: {both}")
    issued = _required_dates(open_invoices, "issued_on", "every open_invoices row needs an issued_on date").dt.date
    late = sorted(open_invoices.loc[issued.to_numpy() > window_start, "invoice"], key=str)
    if late:
        raise ValueError(f"open invoices issued after window_start would be a negative number of days old: {late}")
    return amounts.astype(float), issued


def _validated_open_due(open_invoices: pd.DataFrame, issued: pd.Series) -> pd.Series:
    due: pd.Series = _required_dates(open_invoices, "due_on", "every open_invoices row needs a due_on date").dt.date
    if (due.to_numpy() < issued.to_numpy()).any():
        raise ValueError("an open invoice has due_on before issued_on")
    return due


def _sample_value(payments: Sequence[int], pooled: list[int], threshold: int) -> _Sample:
    """Use the customer's eligible payments first, then the pooled history."""
    basis: Literal["customer", "all customers"] = "customer"
    start = bisect_left(payments, threshold)
    if len(payments) - start < MIN_SAMPLE:
        basis = "all customers"
        payments = pooled
        start = bisect_left(payments, threshold)
    count = len(payments) - start
    if count < MIN_SAMPLE:
        return "none", count, None
    return basis, count, payments[start + (count * PERCENTILE - 1) // 100]


def _week_in_window(event_on: date, window_start: date, weeks: int) -> int | None:
    week = (event_on - window_start).days // 7 + 1
    return week if 1 <= week <= weeks else None


def _forecast_row(
    measure: _Measure,
    sample: _Sample,
    issued_on: date,
    reference: date,
    window_start: date,
    weeks: int,
) -> dict[str, object]:
    basis, size, days = sample
    if days is None:
        expected = max(reference, window_start) if measure == "days_late" else None
        percentile, reason = None, FALLBACK_REASON_INSUFFICIENT_HISTORY
    else:
        expected = reference + timedelta(days=days)
        percentile, reason = PERCENTILE, None
    row: dict[str, object] = {
        "age_days": (window_start - issued_on).days,
        "basis": basis,
        "sample_size": size,
        "percentile": percentile,
        measure: days,
        "expected_on": expected,
        "week": _week_in_window(expected, window_start, weeks) if expected is not None else None,
    }
    if measure == "days_late":
        row["days_overdue"] = (window_start - reference).days
        row["fallback_reason"] = reason
    return row


def _require_weeks(weeks: int) -> None:
    if isinstance(weeks, bool) or not isinstance(weeks, int) or weeks < 1:
        raise ValueError("weeks must be a whole number of at least 1")


def _clearances(invoices: pd.DataFrame, paid: pd.DataFrame) -> pd.DataFrame:
    """One row per settled invoice. Keep the clearance timestamp for each snapshot's cut-off."""
    history = paid.groupby("invoice").agg(issued=("issued", "first"), cleared=("received", "max"))
    keyed = invoices.set_index("invoice")
    history["customer"] = keyed["customer"]
    if "due_on" in keyed:
        history["due_on"] = _required_dates(keyed, "due_on", "every invoices row needs a due_on date")
    return history


def predicted_receipts(
    invoices: pd.DataFrame,
    receipts: pd.DataFrame,
    open_invoices: pd.DataFrame,
    window_start: date,
    weeks: int = 13,
) -> pd.DataFrame:
    """`open_invoices` with the date and week each is forecast to be paid, and why.

    `invoices` and `receipts` are the paid history `collection_profile_from_history`
    takes, checked the same way, with a customer column on `invoices`. Only
    invoices fully cleared before `window_start` (on or before the opening
    snapshot `window_start - 1 day`) enter the training history; later
    clearances are excluded and counted in `result.attrs`.
    When `invoices` has no `due_on` column, the forecast measures days to pay
    from `issued_on` (`age_days`, `basis`, `sample_size`, `percentile`,
    `days_to_pay`, `expected_on`, `week`). When `invoices` includes `due_on`,
    `open_invoices` must also include `due_on` and the forecast conditions
    historical days late (`L = cleared_on - due_on`) on `L >= window_start - due_on`,
    exposing `days_overdue`, `days_late` and `fallback_reason`, falling back to
    due date (or week 1 when already overdue) when fewer than `MIN_SAMPLE`
    comparable paid invoices exist.
    """
    return _predict_with_paid(invoices, receipts, open_invoices, window_start, weeks)[0]


def _predict_with_paid(
    invoices: pd.DataFrame,
    receipts: pd.DataFrame,
    open_invoices: pd.DataFrame,
    window_start: date,
    weeks: int,
) -> tuple[pd.DataFrame, set[str]]:
    """Use the same clearance cut-off for predictions and for invoices leaving the forecast."""
    _require_weeks(weeks)
    if isinstance(window_start, datetime):
        window_start = window_start.date()
    _require_customers(invoices, "invoices")
    history = _clearances(invoices, _paid_history(invoices, receipts))
    return _forecast_at(history, open_invoices, window_start, weeks)


def _forecast_at(
    history: pd.DataFrame,
    open_invoices: pd.DataFrame,
    window_start: date,
    weeks: int,
) -> tuple[pd.DataFrame, set[str]]:
    cleared = history[history["cleared"] < pd.Timestamp(window_start)]
    paid = set(cleared.index.map(str))
    if "due_on" in history:
        if (history["due_on"].to_numpy() < history["issued"].to_numpy()).any():
            raise ValueError("an invoice has due_on before issued_on")
        measure: _Measure = "days_late"
        baseline = cleared["due_on"]
    else:
        measure = "days_to_pay"
        baseline = cleared["issued"]
    customers: list[str] = cleared["customer"].tolist()
    days: list[int] = (cleared["cleared"] - baseline).dt.days.tolist()
    amounts, issued = _validated_open(open_invoices, paid, window_start, measure)
    references = _validated_open_due(open_invoices, issued) if measure == "days_late" else issued
    _require_distinct_customers(set(customers) | set(open_invoices["customer"]))

    pooled = sorted(days)
    by_customer: dict[str, list[int]] = {}
    for name, duration in zip(customers, days, strict=True):
        by_customer.setdefault(name, []).append(duration)
    for values in by_customer.values():
        values.sort()

    rows = []
    for customer, issued_on, reference in zip(open_invoices["customer"], issued, references, strict=True):
        sample = _sample_value(by_customer.get(customer, ()), pooled, (window_start - reference).days)
        rows.append(_forecast_row(measure, sample, issued_on, reference, window_start, weeks))

    forecast = pd.DataFrame(rows, index=open_invoices.index, columns=_COLUMNS[measure])
    integers = {"percentile": "Int64", measure: "Int64", "week": "Int64"}
    result = open_invoices.assign(amount=amounts).join(forecast.astype(integers))
    result.attrs["paid_history_cutoff"] = (window_start - timedelta(days=1)).isoformat()
    result.attrs["eligible_paid_count"] = len(cleared)
    result.attrs["excluded_future_clearances"] = len(history) - len(cleared)
    return result, paid


def predicted_receipt_flows(predicted: pd.DataFrame) -> list[WeeklyFlow]:
    """One receipt per invoice `predicted_receipts` places in the window, named with its basis."""
    flows: list[WeeklyFlow] = []
    days_late_mode = "days_late" in predicted.columns
    for row in predicted[predicted["week"].notna()].itertuples(index=False):
        source = str(row.customer) if row.basis == "customer" else "all customers"
        if days_late_mode and row.basis == "none":
            due_text = row.due_on.isoformat() if isinstance(row.due_on, date) else str(row.due_on)
            name = f"{row.invoice} {row.customer}: due-date fallback ({row.fallback_reason}; due {due_text})"
        elif days_late_mode:
            name = (
                f"{row.invoice} {row.customer}: {row.days_late} days late, the median of "
                f"{row.sample_size} paid invoices from {source} with lateness >= {row.days_overdue} days"
            )
        else:
            name = (
                f"{row.invoice} {row.customer}: {row.days_to_pay} days, the median of "
                f"{row.sample_size} paid invoices from {source} that took {row.age_days} days or more"
            )
        amount = float(cast(SupportsFloat, row.amount))
        week = int(cast(SupportsInt, row.week))
        flows.append(WeeklyFlow(name=name, amount=amount, start_week=week))
    return flows
