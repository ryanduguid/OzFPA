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
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import date, datetime
from pathlib import Path
from typing import Any

import numpy as np
import pandas as pd

from pyfpa._totals import cash_sum
from pyfpa.cash13.exports import (
    _PAID_INVOICE_COLUMNS,
    _PAID_RECEIPT_COLUMNS,
    _read_paid_history_csv,
)
from pyfpa.cash13.receivables import _require_customers, predicted_receipts
from pyfpa.models.working_capital import _dates, _paid_history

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


def _week_in_window(event_on: date, window_start: date, weeks: int) -> int | None:
    week = (event_on - window_start).days // 7 + 1
    return week if 1 <= week <= weeks else None


def _open_invoices_at(
    ledger: pd.DataFrame,
    paid_rows: pd.DataFrame,
    window_start: date,
) -> tuple[pd.DataFrame, pd.DataFrame]:
    ts = pd.Timestamp(window_start)
    is_open = (ledger["issued_on"] <= window_start) & (ledger["actual_cleared_on"] >= window_start)
    subset = ledger.loc[is_open]
    if subset.empty:
        empty_open = pd.DataFrame(columns=["invoice", "customer", "issued_on", "due_on", "amount"])
        return empty_open, paid_rows.iloc[0:0]
    open_ids = set(subset["invoice"])
    future_receipts = paid_rows[(paid_rows["received"] >= ts) & (paid_rows["invoice"].isin(open_ids))]
    remaining_by_inv = {
        inv: cash_sum(group["amount"].tolist())
        for inv, group in future_receipts.groupby("invoice", sort=False)
    }
    open_frame = pd.DataFrame(
        {
            "invoice": subset["invoice"].tolist(),
            "customer": subset["customer"].tolist(),
            "issued_on": subset["issued_on"].tolist(),
            "due_on": subset["due_on"].tolist(),
            "amount": [remaining_by_inv[inv] for inv in subset["invoice"]],
        }
    )
    return open_frame, future_receipts


def _actual_weekly_inflows(
    future_receipts: pd.DataFrame,
    window_start: date,
    weeks: int,
) -> dict[int, list[float]]:
    actual_w: dict[int, list[float]] = {w: [] for w in range(1, weeks + 1)}
    for received_ts, amount in zip(future_receipts["received"], future_receipts["amount"], strict=True):
        week = _week_in_window(received_ts.date(), window_start, weeks)
        if week is not None:
            actual_w[week].append(float(amount))
    return actual_w


def _detail_record(
    row: Any,
    actual_on: date,
    window: _SnapshotWindow,
) -> tuple[dict[str, object], int | None, int | None]:
    actual_week = _week_in_window(actual_on, window.start, window.weeks)
    pred_on: date = row.expected_on
    due_on: date = row.due_on
    due_base_on = due_on if due_on >= window.start else window.start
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
    pred_week = int(row.week) if pd.notna(row.week) else None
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
    future_receipts: pd.DataFrame,
    cleared_of: dict[object, date],
    window: _SnapshotWindow,
) -> tuple[list[dict[str, object]], list[dict[str, object]]]:
    detail_rows: list[dict[str, object]] = []
    actual_w = _actual_weekly_inflows(future_receipts, window.start, window.weeks)
    pred_w: dict[int, list[float]] = {w: [] for w in range(1, window.weeks + 1)}
    due_w: dict[int, list[float]] = {w: [] for w in range(1, window.weeks + 1)}

    for row in predicted.itertuples(index=False):
        record, pred_week, due_base_week = _detail_record(row, cleared_of[row.invoice], window)
        amount = float(row.amount)
        if pred_week is not None:
            pred_w[pred_week].append(amount)
        if due_base_week is not None:
            due_w[due_base_week].append(amount)
        detail_rows.append(record)

    return detail_rows, _weekly_rows(window, actual_w, pred_w, due_w)


def _method_metrics(
    details: pd.DataFrame,
    weekly: pd.DataFrame,
    prefix: str,
) -> dict[str, object]:
    if details.empty:
        return {
            "observations": 0,
            "total_amount": 0.0,
            "mae_days": float("nan"),
            "weighted_mae_days": float("nan"),
            "median_abs_error_days": float("nan"),
            "bias_days": float("nan"),
            "within_1_week_rate": float("nan"),
            "weekly_cash_mae": float("nan"),
        }
    errors = details[f"{prefix}_error_days"].to_numpy(dtype=float)
    abs_errors = details[f"{prefix}_abs_error_days"].to_numpy(dtype=float)
    weights = details["amount"].to_numpy(dtype=float)
    total_amount = cash_sum(weights.tolist())
    within = details[f"{prefix}_within_1_week"].to_numpy(dtype=float)
    weekly_err = weekly[f"{prefix}_abs_error"].to_numpy(dtype=float)
    return {
        "observations": int(len(details)),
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
) -> tuple[pd.DataFrame, pd.DataFrame, dict[object, date]]:
    if "due_on" not in invoices.columns:
        raise ValueError("invoices needs a due_on column to compare against due-date timing")
    if invoices["due_on"].isna().any():
        raise ValueError("every invoices row needs a due_on date")
    _require_customers(invoices, "invoices")

    paid_rows = _paid_history(invoices, receipts)
    cleared = paid_rows.groupby("invoice")["received"].max()
    cleared_of = {inv: ts.date() for inv, ts in cleared.items()}
    issued_dates = _dates(invoices["issued_on"], "issued_on").dt.date
    due_dates = _dates(invoices["due_on"], "due_on").dt.date
    if (due_dates.to_numpy() < issued_dates.to_numpy()).any():
        raise ValueError("an invoice has due_on before issued_on")

    ledger = pd.DataFrame(
        {
            "invoice": invoices["invoice"].to_numpy(),
            "customer": invoices["customer"].to_numpy(),
            "issued_on": issued_dates.to_numpy(),
            "due_on": due_dates.to_numpy(),
            "actual_cleared_on": [cleared_of[inv] for inv in invoices["invoice"]],
        }
    )
    return ledger, paid_rows, cleared_of


def _assemble_backtest(
    all_details: list[dict[str, object]],
    all_weekly: list[dict[str, object]],
) -> ReceivablesBacktest:
    details = pd.DataFrame(all_details, columns=DETAIL_COLUMNS).astype(
        {
            "actual_week": "Int64",
            "predicted_week": "Int64",
            "due_baseline_week": "Int64",
        }
    )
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
    if isinstance(weeks, bool) or not isinstance(weeks, int) or weeks < 1:
        raise ValueError("weeks must be a whole number of at least 1")
    snapshots = _validated_as_of_dates(as_of_dates)
    ledger, paid_rows, cleared_of = _build_paid_ledger(invoices, receipts)

    all_details: list[dict[str, object]] = []
    all_weekly: list[dict[str, object]] = []
    for window_start in snapshots:
        open_at_cutoff, future_receipts = _open_invoices_at(ledger, paid_rows, window_start)
        if open_at_cutoff.empty:
            continue
        predicted = predicted_receipts(invoices, receipts, open_at_cutoff, window_start, weeks=weeks)
        window = _SnapshotWindow(start=window_start, weeks=weeks)
        snap_details, snap_weekly = _snapshot_rows(predicted, future_receipts, cleared_of, window)
        all_details.extend(snap_details)
        all_weekly.extend(snap_weekly)

    return _assemble_backtest(all_details, all_weekly)


def _json_value(value: object) -> object:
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
) -> dict[str, Any]:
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
            method: {key: _json_value(value) for key, value in row.items()}
            for method, row in result.summary.to_dict("index").items()
        },
        "weekly_comparison": [
            {key: _json_value(value) for key, value in row.items()}
            for row in result.weekly_comparison.to_dict("records")
        ],
    }
