# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Walk-forward backtests comparing `predicted_receipts` against due-date collection timing."""

from __future__ import annotations

import json
import math
from datetime import date, datetime, timedelta
from pathlib import Path

import pandas as pd
import pytest

from pyfpa.cash13.backtest import (
    ReceivablesBacktest,
    backtest_receivables,
    backtest_receivables_report,
)

FIXTURES = Path(__file__).resolve().parent / "fixtures/cash13-backtest"
PAID_INVOICES = FIXTURES / "paid-invoices.csv"
PAID_RECEIPTS = FIXTURES / "paid-receipts.csv"


def _ledger(rows: list[tuple[str, str, date, date, float, list[tuple[date, float]]]]) -> tuple[pd.DataFrame, pd.DataFrame]:
    invoices, receipts = [], []
    for invoice, customer, issued, due, amount, pays in rows:
        invoices.append(
            {
                "invoice": invoice,
                "customer": customer,
                "issued_on": issued.isoformat(),
                "due_on": due.isoformat(),
                "amount": amount,
            }
        )
        for received, paid_amount in pays:
            receipts.append({"invoice": invoice, "received_on": received.isoformat(), "amount": paid_amount})
    return pd.DataFrame(invoices), pd.DataFrame(receipts)


def test_backtest_scores_predicted_receipts_against_due_date_without_leakage():
    rows: list[tuple[str, str, date, date, float, list[tuple[date, float]]]] = []
    # 6 prior Slowco invoices cleared before 2026-09-01, consistently 21 days late (due + 21).
    for idx in range(6):
        issued = date(2026, 3, 1) + timedelta(days=14 * idx)
        due = issued + timedelta(days=14)
        cleared = due + timedelta(days=21)
        rows.append((f"S-hist-{idx}", "Slowco", issued, due, 1000.0, [(cleared, 1000.0)]))

    # Open at 2026-09-01: issued 2026-08-25, due 2026-09-08, actually paid 21 days late on 2026-09-29.
    # Also partially paid ($250 before snapshot, $750 after snapshot) to verify remaining-balance weighting.
    rows.append(
        (
            "S-open-1",
            "Slowco",
            date(2026, 8, 25),
            date(2026, 9, 8),
            1000.0,
            [(date(2026, 8, 28), 250.0), (date(2026, 9, 29), 750.0)],
        )
    )
    # Open at 2026-09-01 and already overdue (due 2026-08-29, paid 21 days late on 2026-09-19).
    rows.append(
        (
            "S-open-2",
            "Slowco",
            date(2026, 8, 15),
            date(2026, 8, 29),
            2000.0,
            [(date(2026, 9, 19), 2000.0)],
        )
    )
    # Cleared on 2026-10-10 (after 2026-09-01 snapshot): must NOT leak into 2026-09-01 training history.
    rows.append(
        (
            "S-future",
            "Slowco",
            date(2026, 9, 5),
            date(2026, 9, 19),
            500.0,
            [(date(2026, 10, 10), 500.0)],
        )
    )
    # New customer at 2026-09-25 with < 6 own invoices: exercises pooled 'all customers' fallback (21 days late).
    rows.append(
        (
            "N-open-1",
            "Newco",
            date(2026, 9, 20),
            date(2026, 10, 4),
            1000.0,
            [(date(2026, 10, 25), 1000.0)],
        )
    )

    invoices, receipts = _ledger(rows)
    result = backtest_receivables(
        invoices,
        receipts,
        [datetime(2026, 9, 1, 9, 0), date(2026, 9, 25)],
        weeks=6,
    )
    assert isinstance(result, ReceivablesBacktest)
    # At 2026-09-01: S-open-1 ($750 remaining) and S-open-2 ($2,000) are open; 6 prior paid invoices train Slowco.
    sep1 = result.details[result.details["window_start"] == date(2026, 9, 1)].reset_index(drop=True)
    assert sep1["invoice"].tolist() == ["S-open-1", "S-open-2"]
    assert sep1["amount"].tolist() == [750.0, 2000.0]
    assert sep1["sample_size"].tolist() == [6, 6]
    assert sep1["basis"].tolist() == ["customer", "customer"]
    assert sep1["predicted_on"].tolist() == [date(2026, 9, 29), date(2026, 9, 19)]
    assert sep1["due_baseline_on"].tolist() == [date(2026, 9, 8), date(2026, 9, 1)]
    assert sep1["predicted_abs_error_days"].tolist() == [0, 0]
    assert sep1["due_baseline_abs_error_days"].tolist() == [21, 18]
    assert sep1["predicted_within_1_week"].tolist() == [True, True]
    assert sep1["due_baseline_within_1_week"].tolist() == [False, False]

    # At 2026-09-25: S-open-1, S-future and N-open-1 are open; S-open-2 cleared 2026-09-19 so training sample grows to 7.
    sep25 = result.details[result.details["window_start"] == date(2026, 9, 25)].reset_index(drop=True)
    assert sep25["invoice"].tolist() == ["S-open-1", "S-future", "N-open-1"]
    assert sep25["basis"].tolist() == ["customer", "customer", "all customers"]
    assert sep25["sample_size"].tolist() == [7, 7, 7]

    # Exact weekly comparison check on 2026-09-01 (week 1 = Sep 1..7, week 2 = Sep 8..14, week 3 = Sep 15..21, week 5 = Sep 29..Oct 5).
    w_sep1 = result.weekly_comparison[result.weekly_comparison["window_start"] == date(2026, 9, 1)].set_index("week")
    assert w_sep1["actual_amount"].tolist() == [0.0, 0.0, 2000.0, 0.0, 750.0, 0.0]
    assert w_sep1["predicted_amount"].tolist() == [0.0, 0.0, 2000.0, 0.0, 750.0, 0.0]
    assert w_sep1["due_baseline_amount"].tolist() == [2000.0, 750.0, 0.0, 0.0, 0.0, 0.0]
    assert w_sep1["predicted_abs_error"].tolist() == [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
    assert w_sep1["due_baseline_abs_error"].tolist() == [2000.0, 750.0, 2000.0, 0.0, 750.0, 0.0]

    # Exact summary check: predicted_receipts achieves 0 error across all 5 observations and 12 weekly cells.
    pred = result.summary.loc["predicted_receipts"]
    due = result.summary.loc["due_date"]
    assert pred["observations"] == 5
    assert due["observations"] == 5
    assert pred["total_amount"] == 5000.0
    assert pred["mae_days"] == 0.0
    assert pred["weighted_mae_days"] == 0.0
    assert pred["median_abs_error_days"] == 0.0
    assert pred["bias_days"] == 0.0
    assert pred["within_1_week_rate"] == 1.0
    assert pred["weekly_cash_mae"] == 0.0
    # Due-date baseline errors: Sep 1 S-open-1 (21d), S-open-2 (18d);
    # Sep 25 S-open-1 (overdue -> window_start Sep 25 vs Sep 29 = 4d), S-future (15d), N-open-1 (21d).
    assert due["mae_days"] == pytest.approx((21 + 18 + 4 + 15 + 21) / 5)
    assert due["within_1_week_rate"] == pytest.approx(1 / 5)
    assert due["weekly_cash_mae"] > 0.0


def test_backtest_bins_multi_instalment_post_cutoff_receipts_by_receipt_week():
    # Open at 2026-09-01 with $900 arriving in week 1 (2026-09-03) and clearing $100 in week 7 (2026-10-15),
    # straddling a 4-week window. Week 1 must record actual_amount == 900.0 rather than dropping all $1,000.
    invoices, receipts = _ledger(
        [
            (
                "INST-1",
                "Splitco",
                date(2026, 8, 25),
                date(2026, 9, 8),
                1000.0,
                [(date(2026, 9, 3), 900.0), (date(2026, 10, 15), 100.0)],
            )
        ]
    )
    result = backtest_receivables(invoices, receipts, [date(2026, 9, 1)], weeks=4)
    assert len(result.details) == 1
    assert pd.isna(result.details.loc[0, "actual_week"])
    assert result.details.loc[0, "amount"] == 1000.0
    weekly = result.weekly_comparison.set_index("week")
    assert weekly["actual_amount"].tolist() == [900.0, 0.0, 0.0, 0.0]
    assert weekly["due_baseline_amount"].tolist() == [0.0, 1000.0, 0.0, 0.0]
    assert weekly["due_baseline_abs_error"].tolist() == [900.0, 1000.0, 0.0, 0.0]
    assert result.summary.loc["due_date", "weekly_cash_mae"] == pytest.approx(1900.0 / 4)


def test_backtest_handles_empty_snapshots_and_outside_window_clearances():
    invoices, receipts = _ledger(
        [
            (
                "A-1",
                "Alpha",
                date(2026, 6, 1),
                date(2026, 6, 15),
                400.0,
                [(date(2026, 9, 1), 400.0)],
            ),
            (
                "A-2",
                "Alpha",
                date(2026, 6, 1),
                date(2026, 7, 15),
                600.0,
                [(date(2026, 9, 1), 600.0)],
            ),
        ]
    )
    empty_only = backtest_receivables(invoices, receipts, [date(2026, 5, 1)], weeks=2)
    assert empty_only.details.empty
    assert empty_only.details["actual_week"].dtype == "Int64"
    assert empty_only.details["predicted_week"].dtype == "Int64"
    assert empty_only.details["due_baseline_week"].dtype == "Int64"
    assert empty_only.weekly_comparison.empty
    assert empty_only.summary.loc["predicted_receipts", "observations"] == 0
    assert math.isnan(empty_only.summary.loc["predicted_receipts", "mae_days"])

    outside = backtest_receivables(invoices, receipts, [date(2026, 5, 1), date(2026, 6, 5)], weeks=2)
    assert len(outside.details) == 2
    assert pd.isna(outside.details.loc[0, "actual_week"])
    assert outside.details.loc[0, "basis"] == "none"
    assert outside.details.loc[0, "predicted_week"] == 2
    assert outside.details.loc[0, "due_baseline_week"] == 2
    assert pd.isna(outside.details.loc[1, "predicted_week"])
    assert pd.isna(outside.details.loc[1, "due_baseline_week"])


def test_each_snapshot_uses_only_invoices_cleared_before_it() -> None:
    issued, due = date(2026, 8, 1), date(2026, 9, 10)
    first, second = date(2026, 9, 1), date(2026, 9, 2)
    prior = [(str(i), "Pine", issued, first, 100.0, [(first, 100.0)]) for i in range(6)]
    prior.append(("open", "Pine", issued, due, 100.0, [(first, 40.0), (due, 60.0)]))
    invoices, receipts = _ledger(prior)
    result = backtest_receivables(invoices, receipts, [second, first])
    rows = result.details.loc[result.details["invoice"] == "open"]
    assert rows["window_start"].tolist() == [second, first]
    assert rows["amount"].tolist() == [60.0, 100.0]
    assert rows["sample_size"].tolist() == [6, 0]
    assert rows["basis"].tolist() == ["customer", "none"]


def test_backtest_validates_inputs():
    invoices, receipts = _ledger(
        [
            (
                "A-1",
                "Alpha",
                date(2026, 6, 1),
                date(2026, 6, 15),
                400.0,
                [(date(2026, 6, 15), 400.0)],
            )
        ]
    )
    with pytest.raises(ValueError, match="weeks must be a whole number"):
        backtest_receivables(invoices, receipts, [date(2026, 6, 5)], weeks=0)
    with pytest.raises(ValueError, match="weeks must be a whole number"):
        backtest_receivables(invoices, receipts, [date(2026, 6, 5)], weeks=True)
    with pytest.raises(ValueError, match="at least one snapshot date"):
        backtest_receivables(invoices, receipts, [])
    with pytest.raises(ValueError, match="not missing values"):
        backtest_receivables(invoices, receipts, [pd.NaT])
    with pytest.raises(ValueError, match="date objects"):
        backtest_receivables(invoices, receipts, ["2026-06-05"])  # type: ignore[list-item]
    with pytest.raises(ValueError, match="duplicate date"):
        backtest_receivables(invoices, receipts, [date(2026, 6, 5), date(2026, 6, 5)])
    with pytest.raises(ValueError, match="due_on column"):
        backtest_receivables(invoices.drop(columns="due_on"), receipts, [date(2026, 6, 5)])
    missing_due = invoices.assign(due_on=pd.NA)
    with pytest.raises(ValueError, match="every invoices row needs a due_on date"):
        backtest_receivables(missing_due, receipts, [date(2026, 6, 5)])
    bad_due = invoices.assign(due_on="2026-05-01")
    with pytest.raises(ValueError, match="due_on before issued_on"):
        backtest_receivables(bad_due, receipts, [date(2026, 6, 5)])


def test_report_from_csvs_is_json_ready_and_hand_checkable():
    # 6 paid invoices each cleared 14 days after due; D-7 ($1,500, due 3 Sep) and D-8 ($2,500,
    # due 10 Sep) are open at 1 Sep and also clear 14 days late, in weeks 3 and 4.
    report = backtest_receivables_report(PAID_INVOICES, PAID_RECEIPTS, [date(2026, 9, 1)], weeks=4)
    assert report["summary"]["predicted_receipts"] == {
        "observations": 2, "total_amount": 4000.0, "mae_days": 0.0, "weighted_mae_days": 0.0,
        "median_abs_error_days": 0.0, "bias_days": 0.0, "within_1_week_rate": 1.0, "weekly_cash_mae": 0.0,
    }
    assert report["summary"]["due_date"] == {
        "observations": 2, "total_amount": 4000.0, "mae_days": 14.0, "weighted_mae_days": 14.0,
        "median_abs_error_days": 14.0, "bias_days": -14.0, "within_1_week_rate": 0.0,
        "weekly_cash_mae": (1500 + 2500 + 1500 + 2500) / 4,
    }
    weekly = report["weekly_comparison"]
    assert [row["window_start"] for row in weekly] == ["2026-09-01"] * 4
    assert [row["actual_amount"] for row in weekly] == [0.0, 0.0, 1500.0, 2500.0]
    assert [row["predicted_amount"] for row in weekly] == [0.0, 0.0, 1500.0, 2500.0]
    assert [row["due_baseline_amount"] for row in weekly] == [1500.0, 2500.0, 0.0, 0.0]
    # Nothing was open on 1 May, so every metric is undefined and comes back as null, not NaN.
    empty = backtest_receivables_report(PAID_INVOICES, PAID_RECEIPTS, [date(2026, 5, 1)])
    assert empty["weekly_comparison"] == []
    assert empty["summary"]["due_date"]["observations"] == 0
    assert empty["summary"]["due_date"]["mae_days"] is None
    json.dumps(empty, allow_nan=False)


def test_report_accepts_52_weeks_and_refuses_53_before_reading_files(tmp_path):
    longest = backtest_receivables_report(PAID_INVOICES, PAID_RECEIPTS, [date(2026, 9, 1)], weeks=52)
    assert len(longest["weekly_comparison"]) == 52
    for weeks in (0, 53, True, 4.0):
        with pytest.raises(ValueError, match="weeks must be a whole number from 1 to 52"):
            backtest_receivables_report(tmp_path / "absent.csv", tmp_path / "absent.csv", [date(2026, 9, 1)],
                                        weeks=weeks)  # type: ignore[arg-type]


def test_cli_reports_the_backtest_and_refuses_bad_input(run_cli, tmp_path):
    args = ["cash13-backtest", str(tmp_path), "--paid-invoices", str(PAID_INVOICES),
            "--paid-receipts", str(PAID_RECEIPTS), "--as-of", "2026-09-01", "--weeks", "4"]
    result = run_cli(*args)
    assert result.returncode == 0, result.stderr
    payload = json.loads(result.stdout)
    assert payload["command"] == "cash13-backtest"
    assert payload["data"] == backtest_receivables_report(PAID_INVOICES, PAID_RECEIPTS, [date(2026, 9, 1)], weeks=4)

    assert run_cli(*args[:-1], "52").returncode == 0
    for weeks in ("0", "53"):
        refused = run_cli(*args[:-1], weeks)
        assert refused.returncode == 1
        assert json.loads(refused.stdout)["error"] == {
            "type": "invalid_backtest", "message": "weeks must be a whole number from 1 to 52"}
    missing = run_cli(*args[:3], str(tmp_path / "missing.csv"), *args[4:])
    assert json.loads(missing.stdout)["error"]["type"] == "invalid_backtest"
    assert run_cli(*args[:7], "1/09/2026").returncode == 2
