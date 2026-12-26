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

import math
from collections.abc import Sequence
from datetime import date, datetime, timedelta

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


def _validated_open(
    open_invoices: pd.DataFrame,
    paid: set[str],
    window_start: date,
    *,
    forecast_columns: Sequence[str] | None = None,
    require_due_on: bool = False,
) -> tuple[pd.Series, pd.Series]:
    """The open invoices' amounts and issue dates, once each row can be placed without guessing."""
    required = {"invoice", "customer", "issued_on", "amount"} | ({"due_on"} if require_due_on else set())
    missing = required - set(open_invoices.columns)
    if missing:
        needed = "invoice, customer, issued_on, due_on and amount" if require_due_on else "invoice, customer, issued_on and amount"
        raise ValueError(f"open_invoices needs columns {needed}; missing {sorted(missing)}")
    cols = FORECAST_COLUMNS if forecast_columns is None else forecast_columns
    taken = [column for column in cols if column in open_invoices.columns]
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
    if open_invoices["issued_on"].isna().any():
        raise ValueError("every open_invoices row needs an issued_on date")
    issued = _dates(open_invoices["issued_on"], "issued_on").dt.date
    late = sorted(open_invoices.loc[issued.to_numpy() > window_start, "invoice"], key=str)
    if late:
        raise ValueError(f"open invoices issued after window_start would be a negative number of days old: {late}")
    return amounts.astype(float), issued


def _validated_open_due(open_invoices: pd.DataFrame, issued: pd.Series) -> pd.Series:
    if open_invoices["due_on"].isna().any():
        raise ValueError("every open_invoices row needs a due_on date")
    due = _dates(open_invoices["due_on"], "due_on").dt.date
    if (due.to_numpy() < issued.to_numpy()).any():
        raise ValueError("an open invoice has due_on before issued_on")
    return due


def _index_history(customers: Sequence[str], values: np.ndarray) -> tuple[np.ndarray, dict[str, np.ndarray]]:
    """Globally sorted history values and each customer's sorted values."""
    pooled = np.sort(values)
    grouped: dict[str, list[int]] = {}
    for customer, value in zip(customers, values.tolist(), strict=True):
        grouped.setdefault(customer, []).append(value)
    by_customer = {customer: np.sort(np.asarray(items, dtype=values.dtype)) for customer, items in grouped.items()}
    return pooled, by_customer


def _sample_value(
    customer: str,
    threshold: int,
    pooled: np.ndarray,
    by_customer: dict[str, np.ndarray],
) -> tuple[str, int, int | None]:
    """Nearest-rank percentile from the customer's values >= threshold, else pooled."""
    own = by_customer.get(customer)
    if own is not None:
        start = int(np.searchsorted(own, threshold, side="left"))
        count = len(own) - start
        if count >= MIN_SAMPLE:
            return "customer", count, int(own[start + math.ceil(count * PERCENTILE / 100) - 1])
    start = int(np.searchsorted(pooled, threshold, side="left"))
    count = len(pooled) - start
    if count < MIN_SAMPLE:
        return "none", count, None
    return "all customers", count, int(pooled[start + math.ceil(count * PERCENTILE / 100) - 1])


def _days_late_history(
    invoices: pd.DataFrame,
    cleared: pd.DataFrame,
    customer_of: dict[object, str],
) -> tuple[list[str], np.ndarray]:
    if invoices["due_on"].isna().any():
        raise ValueError("every invoices row needs a due_on date")
    paid_issued = pd.Series(_dates(invoices["issued_on"], "issued_on").to_numpy(), index=invoices["invoice"])
    paid_due = pd.Series(_dates(invoices["due_on"], "due_on").to_numpy(), index=invoices["invoice"])
    if (paid_due.to_numpy() < paid_issued.to_numpy()).any():
        raise ValueError("an invoice has due_on before issued_on")
    due_of = dict(zip(invoices["invoice"], paid_due, strict=True))
    cleared_due = pd.to_datetime([due_of[invoice] for invoice in cleared.index])
    customers = [customer_of[invoice] for invoice in cleared.index]
    days_late = (cleared["cleared"] - cleared_due).dt.days.to_numpy()
    return customers, days_late


def _days_late_row(
    customer: str,
    issued_on: date,
    due_on: date,
    pooled: np.ndarray,
    by_customer: dict[str, np.ndarray],
    window_start: date,
    weeks: int,
) -> dict[str, object]:
    age = (window_start - issued_on).days
    days_overdue = (window_start - due_on).days
    basis, sample_size, lateness = _sample_value(customer, days_overdue, pooled, by_customer)
    if lateness is None:
        expected = due_on if due_on >= window_start else window_start
        week = (expected - window_start).days // 7 + 1
        return {
            "age_days": age,
            "days_overdue": days_overdue,
            "basis": basis,
            "sample_size": sample_size,
            "percentile": pd.NA,
            "days_late": pd.NA,
            "expected_on": expected,
            "week": week if week <= weeks else pd.NA,
            "fallback_reason": FALLBACK_REASON_INSUFFICIENT_HISTORY,
        }
    expected = due_on + timedelta(days=lateness)
    week = (expected - window_start).days // 7 + 1
    return {
        "age_days": age,
        "days_overdue": days_overdue,
        "basis": basis,
        "sample_size": sample_size,
        "percentile": PERCENTILE,
        "days_late": lateness,
        "expected_on": expected,
        "week": week if week <= weeks else pd.NA,
        "fallback_reason": None,
    }


def _cleared_history(
    invoices: pd.DataFrame,
    receipts: pd.DataFrame,
    window_start: date,
) -> tuple[pd.DataFrame, int]:
    """Fully settled invoices cleared before `window_start`, and the count excluded after cutoff."""
    paid = _paid_history(invoices, receipts)
    cleared = paid.groupby("invoice").agg(issued=("issued", "first"), cleared=("received", "max"))
    eligible = cleared[cleared["cleared"] < pd.Timestamp(window_start)]
    return eligible, int(len(cleared) - len(eligible))


def _attach_cutoff_attrs(
    result: pd.DataFrame,
    window_start: date,
    eligible_count: int,
    excluded_count: int,
) -> pd.DataFrame:
    result.attrs["paid_history_cutoff"] = (window_start - timedelta(days=1)).isoformat()
    result.attrs["eligible_paid_count"] = eligible_count
    result.attrs["excluded_future_clearances"] = excluded_count
    return result


def _predict_days_late(
    invoices: pd.DataFrame,
    cleared: pd.DataFrame,
    paid: set[str],
    customer_of: dict[object, str],
    open_invoices: pd.DataFrame,
    window_start: date,
    weeks: int,
) -> pd.DataFrame:
    customers, days_late = _days_late_history(invoices, cleared, customer_of)
    amounts, issued = _validated_open(
        open_invoices,
        paid,
        window_start,
        forecast_columns=DAYS_LATE_FORECAST_COLUMNS,
        require_due_on=True,
    )
    open_due = _validated_open_due(open_invoices, issued)
    _require_distinct_customers(set(customers) | set(open_invoices["customer"]))
    pooled, by_customer = _index_history(customers, days_late)
    rows = [
        _days_late_row(customer, issued_on, due_on, pooled, by_customer, window_start, weeks)
        for customer, issued_on, due_on in zip(open_invoices["customer"], issued, open_due, strict=True)
    ]
    forecast = pd.DataFrame(rows, index=open_invoices.index, columns=DAYS_LATE_FORECAST_COLUMNS)
    integers = {"percentile": "Int64", "days_late": "Int64", "week": "Int64"}
    return open_invoices.assign(amount=amounts).join(forecast.astype(integers))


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
    if isinstance(weeks, bool) or not isinstance(weeks, int) or weeks < 1:
        raise ValueError("weeks must be a whole number of at least 1")
    if isinstance(window_start, datetime):
        window_start = window_start.date()
    _require_customers(invoices, "invoices")
    cleared, excluded = _cleared_history(invoices, receipts, window_start)
    paid = set(cleared.index.map(str))
    customer_of = dict(zip(invoices["invoice"], invoices["customer"], strict=True))
    if "due_on" in invoices.columns:
        result = _predict_days_late(invoices, cleared, paid, customer_of, open_invoices, window_start, weeks)
        return _attach_cutoff_attrs(result, window_start, len(cleared), excluded), paid
    customers = [customer_of[invoice] for invoice in cleared.index]
    days_arr = (cleared["cleared"] - cleared["issued"]).dt.days.to_numpy()
    amounts, issued = _validated_open(open_invoices, paid, window_start)
    _require_distinct_customers(set(customers) | set(open_invoices["customer"]))
    pooled, by_customer = _index_history(customers, days_arr)

    rows: list[dict[str, object]] = []
    for customer, issued_on in zip(open_invoices["customer"], issued, strict=True):
        age = (window_start - issued_on).days
        basis, sample_size, days = _sample_value(customer, age, pooled, by_customer)
        if days is None:
            rows.append({"age_days": age, "basis": basis, "sample_size": sample_size, "percentile": pd.NA,
                         "days_to_pay": pd.NA, "expected_on": None, "week": pd.NA})
            continue
        expected = issued_on + timedelta(days=days)
        week = (expected - window_start).days // 7 + 1
        rows.append({"age_days": age, "basis": basis, "sample_size": sample_size, "percentile": PERCENTILE,
                     "days_to_pay": days, "expected_on": expected, "week": week if week <= weeks else pd.NA})
    forecast = pd.DataFrame(rows, index=open_invoices.index, columns=FORECAST_COLUMNS)
    integers = {"percentile": "Int64", "days_to_pay": "Int64", "week": "Int64"}
    result = open_invoices.assign(amount=amounts).join(forecast.astype(integers))
    return _attach_cutoff_attrs(result, window_start, len(cleared), excluded), paid


def predicted_receipt_flows(predicted: pd.DataFrame) -> list[WeeklyFlow]:
    """One receipt per invoice `predicted_receipts` places in the window, named with its basis."""
    flows: list[WeeklyFlow] = []
    days_late_mode = "days_late" in predicted.columns
    for row in predicted[predicted["week"].notna()].itertuples(index=False):
        if days_late_mode:
            if row.basis == "none":
                due_text = row.due_on.isoformat() if isinstance(row.due_on, date) else str(row.due_on)
                name = f"{row.invoice} {row.customer}: due-date fallback ({row.fallback_reason}; due {due_text})"
            else:
                source = row.customer if row.basis == "customer" else "all customers"
                name = (
                    f"{row.invoice} {row.customer}: {row.days_late} days late, the median of "
                    f"{row.sample_size} paid invoices from {source} with lateness >= {row.days_overdue} days"
                )
        else:
            source = row.customer if row.basis == "customer" else "all customers"
            name = (f"{row.invoice} {row.customer}: {row.days_to_pay} days, the median of "
                    f"{row.sample_size} paid invoices from {source} that took {row.age_days} days or more")
        flows.append(WeeklyFlow(name=name, amount=float(row.amount), start_week=int(row.week)))
    return flows
