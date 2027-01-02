# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Walk-forward backtest comparing `predicted_receipts` against due-date timing on paid history.

At each historical snapshot `window_start`, every invoice issued on or before
`window_start` and cleared on or after `window_start` is treated as open with
its unpaid balance still due on or after `window_start`. `predicted_receipts`
sees only invoices fully cleared strictly before `window_start`, matching the
production cutoff rule with no look-ahead leakage. Both methods are scored
against each invoice's actual clearance date and against actual post-cutoff
cash receipts binned by receipt date across weeks `1..weeks`.
"""

from __future__ import annotations

import math
from collections import defaultdict
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import date, datetime
from pathlib import Path
from typing import Literal, Protocol, TypedDict, cast

import numpy as np
import pandas as pd

from pyfpa._totals import cash_sum
from pyfpa.cash13.exports import (
    _PAID_INVOICE_COLUMNS,
    _PAID_RECEIPT_COLUMNS,
    _read_paid_history_csv,
)
from pyfpa.cash13.receivables import (
    _clearances,
    _forecast_at,
    _require_customers,
    _require_weeks,
    _week_in_window,
)
from pyfpa.models.working_capital import _paid_history

DETAIL_COLUMNS = [
    "window_start",
    "invoice",
    "customer",
    "amount",
    "issued_on",
    "due_on",
    "actual_cleared_on",
    "actual_week",
    "basis",
    "sample_size",
    "predicted_on",
    "predicted_week",
    "due_baseline_on",
    "due_baseline_week",
    "predicted_error_days",
    "due_baseline_error_days",
    "predicted_abs_error_days",
    "due_baseline_abs_error_days",
    "predicted_within_1_week",
    "due_baseline_within_1_week",
]
WEEKLY_COLUMNS = [
    "window_start",
    "week",
    "actual_amount",
    "predicted_amount",
    "due_baseline_amount",
    "predicted_abs_error",
    "due_baseline_abs_error",
]
SUMMARY_COLUMNS = [
    "observations",
    "total_amount",
    "mae_days",
    "weighted_mae_days",
    "median_abs_error_days",
    "bias_days",
    "within_1_week_rate",
    "weekly_cash_mae",
]


@dataclass(frozen=True)
class ReceivablesBacktest:
    """Walk-forward comparison of `predicted_receipts` and due-date collection timing."""

    details: pd.DataFrame
    weekly_comparison: pd.DataFrame
    summary: pd.DataFrame


@dataclass(frozen=True)
class _SnapshotWindow:
    start: date
    weeks: int


def _validated_as_of_dates(as_of_dates: Sequence[date]) -> list[date]:
    if not as_of_dates:
        raise ValueError("as_of_dates must contain at least one snapshot date")
    normalised: list[date] = []
    seen: set[date] = set()
    for raw in as_of_dates:
        if pd.isna(raw):
            raise ValueError("as_of_dates must contain valid date objects, not missing values")
        if isinstance(raw, datetime):
            day = raw.date()
        elif isinstance(raw, date):
            day = raw
        else:
            raise ValueError(f"as_of_dates must contain date objects, got {type(raw).__name__}")
        if day in seen:
            raise ValueError(f"as_of_dates contains duplicate date {day.isoformat()}")
        seen.add(day)
        normalised.append(day)
    return normalised


class _DuePrediction(Protocol):
    invoice: object
    customer: str
    issued_on: date
    due_on: date
    amount: float
    basis: Literal["customer", "all customers", "none"]
    sample_size: int
    expected_on: date
    week: int | pd.api.typing.NAType


def _open_invoices_at(
    ledger: pd.DataFrame,
    paid_rows: pd.DataFrame,
    window: _SnapshotWindow,
) -> tuple[pd.DataFrame, dict[int, list[float]]]:
    actual: defaultdict[int, list[float]] = defaultdict(list)
    is_open = (ledger["issued_on"] <= window.start) & (ledger["actual_cleared_on"] >= window.start)
    subset = ledger.loc[is_open, ["invoice", "customer", "issued_on", "due_on"]].reset_index(drop=True)
    if subset.empty:
        return subset, actual
    future = paid_rows[
        (paid_rows["received"] >= pd.Timestamp(window.start)) & paid_rows["invoice"].isin(subset["invoice"])
    ]
    remaining: dict[object, list[float]] = {}
    for invoice, received, amount in zip(future["invoice"], future["received"], future["amount"], strict=True):
        remaining.setdefault(invoice, []).append(amount)
        week = _week_in_window(received.date(), window.start, window.weeks)
        if week is not None:
            actual[week].append(amount)
    subset["amount"] = [cash_sum(remaining[invoice]) for invoice in subset["invoice"]]
    return subset, actual


def _detail_record(
    row: _DuePrediction,
    actual_on: date,
    window: _SnapshotWindow,
) -> tuple[dict[str, object], int | None, int | None]:
    actual_week = _week_in_window(actual_on, window.start, window.weeks)
    pred_on = row.expected_on
    due_on = row.due_on
    due_base_on = max(due_on, window.start)
    due_base_week = _week_in_window(due_base_on, window.start, window.weeks)
    pred_err = (pred_on - actual_on).days
    due_err = (due_base_on - actual_on).days
    record: dict[str, object] = {
        "window_start": window.start,
        "invoice": row.invoice,
        "customer": row.customer,
        "amount": float(row.amount),
        "issued_on": row.issued_on,
        "due_on": due_on,
        "actual_cleared_on": actual_on,
        "actual_week": pd.NA if actual_week is None else actual_week,
        "basis": row.basis,
        "sample_size": int(row.sample_size),
        "predicted_on": pred_on,
        "predicted_week": row.week,
        "due_baseline_on": due_base_on,
        "due_baseline_week": pd.NA if due_base_week is None else due_base_week,
        "predicted_error_days": pred_err,
        "due_baseline_error_days": due_err,
        "predicted_abs_error_days": abs(pred_err),
        "due_baseline_abs_error_days": abs(due_err),
        "predicted_within_1_week": abs(pred_err) <= 7,
        "due_baseline_within_1_week": abs(due_err) <= 7,
    }
    pred_week = None if isinstance(row.week, pd.api.typing.NAType) else int(row.week)
    return record, pred_week, due_base_week


def _weekly_rows(
    window: _SnapshotWindow,
    actual_w: dict[int, list[float]],
    pred_w: dict[int, list[float]],
    due_w: dict[int, list[float]],
) -> list[dict[str, object]]:
    rows: list[dict[str, object]] = []
    for week in range(1, window.weeks + 1):
        actual_amt = cash_sum(actual_w[week])
        pred_amt = cash_sum(pred_w[week])
        due_amt = cash_sum(due_w[week])
        rows.append(
            {
                "window_start": window.start,
                "week": week,
                "actual_amount": actual_amt,
                "predicted_amount": pred_amt,
                "due_baseline_amount": due_amt,
                "predicted_abs_error": abs(pred_amt - actual_amt),
                "due_baseline_abs_error": abs(due_amt - actual_amt),
            }
        )
    return rows


def _snapshot_rows(
    predicted: pd.DataFrame,
    actual_w: dict[int, list[float]],
    cleared_of: dict[object, date],
    window: _SnapshotWindow,
) -> tuple[list[dict[str, object]], list[dict[str, object]]]:
    detail_rows: list[dict[str, object]] = []
    pred_w: defaultdict[int, list[float]] = defaultdict(list)
    due_w: defaultdict[int, list[float]] = defaultdict(list)

    for item in predicted.itertuples(index=False):
        row = cast(_DuePrediction, item)
        record, pred_week, due_base_week = _detail_record(row, cleared_of[row.invoice], window)
        amount = row.amount
        if pred_week is not None:
            pred_w[pred_week].append(amount)
        if due_base_week is not None:
            due_w[due_base_week].append(amount)
        detail_rows.append(record)

    return detail_rows, _weekly_rows(window, actual_w, pred_w, due_w)


def _method_metrics(
    details: pd.DataFrame,
    weekly: pd.DataFrame,
    prefix: Literal["predicted", "due_baseline"],
) -> dict[str, float]:
    if details.empty:
        return dict.fromkeys(SUMMARY_COLUMNS, math.nan) | {"observations": 0, "total_amount": 0.0}
    errors = details[f"{prefix}_error_days"].to_numpy(dtype=float)
    abs_errors = details[f"{prefix}_abs_error_days"].to_numpy(dtype=float)
    weights = details["amount"].to_numpy(dtype=float)
    total_amount = cash_sum(weights.tolist())
    within = details[f"{prefix}_within_1_week"].to_numpy(dtype=float)
    weekly_err = weekly[f"{prefix}_abs_error"].to_numpy(dtype=float)
    return {
        "observations": len(details),
        "total_amount": total_amount,
        "mae_days": float(np.mean(abs_errors)),
        "weighted_mae_days": float(np.sum(abs_errors * weights) / total_amount),
        "median_abs_error_days": float(np.median(abs_errors)),
        "bias_days": float(np.mean(errors)),
        "within_1_week_rate": float(np.mean(within)),
        "weekly_cash_mae": float(np.mean(weekly_err)),
    }


def _build_paid_ledger(
    invoices: pd.DataFrame,
    receipts: pd.DataFrame,
) -> tuple[pd.DataFrame, pd.DataFrame, pd.DataFrame]:
    if "due_on" not in invoices.columns:
        raise ValueError("invoices needs a due_on column to compare against due-date timing")
    if invoices["due_on"].isna().any():
        raise ValueError("every invoices row needs a due_on date")
    _require_customers(invoices, "invoices")

    paid_rows = _paid_history(invoices, receipts)
    history = _clearances(invoices, paid_rows)
    ledger = history.reindex(invoices["invoice"]).reset_index()
    ledger["issued_on"] = ledger["issued"].dt.date
    ledger["due_on"] = ledger["due_on"].dt.date
    ledger["actual_cleared_on"] = ledger["cleared"].dt.date
    if (ledger["due_on"] < ledger["issued_on"]).any():
        raise ValueError("an invoice has due_on before issued_on")
    return ledger, paid_rows, history


def _assemble_backtest(
    all_details: list[dict[str, object]],
    all_weekly: list[dict[str, object]],
) -> ReceivablesBacktest:
    week_types = dict.fromkeys(("actual_week", "predicted_week", "due_baseline_week"), "Int64")
    details = pd.DataFrame(all_details, columns=DETAIL_COLUMNS).astype(week_types)
    weekly = pd.DataFrame(all_weekly, columns=WEEKLY_COLUMNS)
    summary = pd.DataFrame.from_dict(
        {
            "predicted_receipts": _method_metrics(details, weekly, "predicted"),
            "due_date": _method_metrics(details, weekly, "due_baseline"),
        },
        orient="index",
        columns=SUMMARY_COLUMNS,
    )
    summary.index.name = "method"
    return ReceivablesBacktest(details=details, weekly_comparison=weekly, summary=summary)


def backtest_receivables(
    invoices: pd.DataFrame,
    receipts: pd.DataFrame,
    as_of_dates: Sequence[date],
    *,
    weeks: int = 13,
) -> ReceivablesBacktest:
    """Score `predicted_receipts` against due-date collection timing at historical cutoffs."""
    _require_weeks(weeks)
    snapshots = _validated_as_of_dates(as_of_dates)
    ledger, paid_rows, history = _build_paid_ledger(invoices, receipts)
    cleared_of: dict[object, date] = dict(zip(ledger["invoice"], ledger["actual_cleared_on"], strict=True))

    all_details: list[dict[str, object]] = []
    all_weekly: list[dict[str, object]] = []
    for window_start in snapshots:
        window = _SnapshotWindow(start=window_start, weeks=weeks)
        open_at_cutoff, actual = _open_invoices_at(ledger, paid_rows, window)
        if open_at_cutoff.empty:
            continue
        predicted, _ = _forecast_at(history, open_at_cutoff, window_start, weeks)
        snap_details, snap_weekly = _snapshot_rows(predicted, actual, cleared_of, window)
        all_details.extend(snap_details)
        all_weekly.extend(snap_weekly)

    return _assemble_backtest(all_details, all_weekly)


class _BacktestReport(TypedDict):
    summary: dict[str, dict[str, float | str | None]]
    weekly_comparison: list[dict[str, float | str | None]]


def _json_value(value: date | float) -> str | float | None:
    # JSON has no date or NaN: dates become ISO text and a metric with no observations is null.
    if isinstance(value, date):
        return value.isoformat()
    if isinstance(value, float) and math.isnan(value):
        return None
    return value


def backtest_receivables_report(
    paid_invoices: str | Path,
    paid_receipts: str | Path,
    as_of_dates: Sequence[date],
    *,
    weeks: int = 13,
) -> _BacktestReport:
    """Run `backtest_receivables` on paid-history CSVs and return its summary and weekly comparison as JSON data.

    The CSVs are read as `cash13-from-export` reads `--paid-invoices` and `--paid-receipts`.
    `weeks` is bounded like `Cash13Config.weeks`, before any file is read.
    """
    if isinstance(weeks, bool) or not isinstance(weeks, int) or not 1 <= weeks <= 52:
        raise ValueError("weeks must be a whole number from 1 to 52")
    result = backtest_receivables(
        _read_paid_history_csv(paid_invoices, _PAID_INVOICE_COLUMNS),
        _read_paid_history_csv(paid_receipts, _PAID_RECEIPT_COLUMNS),
        as_of_dates,
        weeks=weeks,
    )
    return {
        "summary": {
            str(method): {str(key): _json_value(value) for key, value in row.items()}
            for method, row in result.summary.to_dict("index").items()
        },
        "weekly_comparison": [
            {str(key): _json_value(value) for key, value in row.items()}
            for row in result.weekly_comparison.to_dict("records")
        ],
    }
