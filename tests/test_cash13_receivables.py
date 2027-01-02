# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Open invoices placed by how each customer has paid before.

All customers, invoices and amounts are invented. Expected weeks are worked
out by hand beside each case: week n runs 7 days from 2 November 2026 plus
7(n - 1) days.
"""

import math
import random
from datetime import date, datetime, timedelta

import pandas as pd
import pytest

from pyfpa.cash13.forecast import cash13_forecast
from pyfpa.cash13.receivables import (
    MIN_SAMPLE,
    predicted_receipt_flows,
    predicted_receipts,
)
from pyfpa.cash13.schemas import Cash13Config

START = date(2026, 11, 2)

# Days each paid invoice took: Quickpay's median is 14 (the 3rd smallest of 6),
# Slowpay's 50, and Newco has paid once, in 30 days.
PAID_DAYS = {"Quickpay": [10, 12, 14, 14, 16, 20], "Slowpay": [40, 45, 50, 55, 60, 70], "Newco": [30]}


def _history(paid_days=None) -> tuple[pd.DataFrame, pd.DataFrame]:
    paid_days = PAID_DAYS if paid_days is None else paid_days
    invoices, receipts = [], []
    for customer, all_days in paid_days.items():
        for number, days in enumerate(all_days):
            invoice = f"{customer}-paid-{number}"
            issued = date(2026, 3, 1) + timedelta(days=7 * number)
            invoices.append({"invoice": invoice, "customer": customer, "issued_on": issued.isoformat(),
                             "amount": 1000.0})
            # Paid in 2 parts: the invoice is paid when the second arrives.
            receipts.append({"invoice": invoice, "received_on": issued.isoformat(), "amount": 400.0})
            receipts.append({"invoice": invoice, "received_on": (issued + timedelta(days=days)).isoformat(),
                             "amount": 600.0})
    return pd.DataFrame(invoices), pd.DataFrame(receipts)


def _open(*rows) -> pd.DataFrame:
    return pd.DataFrame(rows, columns=["invoice", "customer", "issued_on", "amount"])


def test_each_customer_is_forecast_from_its_own_history():
    predicted = predicted_receipts(*_history(), _open(
        # 7 days old; all 6 of Quickpay's took 7 or more: 14 days, 9 November, week 2.
        ("Q-1", "Quickpay", "2026-10-26", 1000.0),
        # 7 days old; Slowpay's median is 50 days: 15 December, week 7.
        ("S-1", "Slowpay", "2026-10-26", 5000.0),
        # Newco has 1 paid invoice, under 6, so all customers' that took 14 days or more:
        # 14, 14, 16, 20, 30, 40, 45, 50, 55, 60, 70; the 6th of 11 is 40 days, 28 November, week 4.
        ("N-1", "Newco", "2026-10-19", 3000.0),
        # 46 days old: only 4 paid invoices took that long, from anyone. Not forecast.
        ("S-2", "Slowpay", "2026-09-17", 2000.0),
    ), START)
    assert predicted["basis"].tolist() == ["customer", "customer", "all customers", "none"]
    assert predicted["sample_size"].tolist() == [6, 6, 11, 4]
    assert predicted["days_to_pay"].tolist() == [14, 50, 40, pd.NA]
    assert predicted["expected_on"].tolist() == [date(2026, 11, 9), date(2026, 12, 15), date(2026, 11, 28), None]
    assert predicted["week"].tolist() == [2, 7, 4, pd.NA]
    assert predicted["percentile"].tolist() == [50, 50, 50, pd.NA]
    assert predicted["age_days"].tolist() == [7, 7, 14, 46]

    flows = predicted_receipt_flows(predicted)
    assert [(flow.start_week, flow.amount) for flow in flows] == [(2, 1000.0), (7, 5000.0), (4, 3000.0)]
    assert flows[0].name == "Q-1 Quickpay: 14 days, the median of 6 paid invoices from Quickpay that took 7 days or more"
    assert flows[2].name == ("N-1 Newco: 40 days, the median of 11 paid invoices from all customers "
                             "that took 14 days or more")


def test_the_portfolio_measure_alone_would_put_a_fast_payer_later():
    # Pooling every customer, Quickpay's invoice would take the 7th of 13 paid
    # invoices, 30 days: 25 November, week 4, not week 2.
    pooled = {"Everyone": [days for all_days in PAID_DAYS.values() for days in all_days]}
    open_invoice = _open(("Q-1", "Everyone", "2026-10-26", 1000.0))
    assert predicted_receipts(*_history(pooled), open_invoice, START)["week"].tolist() == [4]


def test_a_customer_with_fewer_than_six_comparable_payments_falls_back():
    five = {"Fiveco": [10, 10, 10, 10, 10], "Other": [60] * 6}
    predicted = predicted_receipts(*_history(five), _open(("F-1", "Fiveco", "2026-11-02", 10.0)), START)
    # Fiveco's 5 say 10 days; all 11 say the 6th smallest, 60 days.
    assert (predicted["basis"].item(), predicted["days_to_pay"].item()) == ("all customers", 60)
    six = {"Fiveco": [10] * 6, "Other": [60] * 6}
    predicted = predicted_receipts(*_history(six), _open(("F-1", "Fiveco", "2026-11-02", 10.0)), START)
    assert (predicted["basis"].item(), predicted["days_to_pay"].item()) == ("customer", 10)
    assert MIN_SAMPLE == 6


def test_an_invoice_expected_after_the_window_stays_owed_with_its_date():
    predicted = predicted_receipts(*_history(), _open(("S-1", "Slowpay", "2026-10-26", 5000.0)), START, weeks=4)
    assert predicted["expected_on"].tolist() == [date(2026, 12, 15)]
    assert predicted["week"].tolist() == [pd.NA]
    assert predicted_receipt_flows(predicted) == []


def test_extra_columns_are_kept_and_text_amounts_become_numbers():
    open_invoices = _open(("Q-1", "Quickpay", date(2026, 10, 26), "1000.50")).assign(due_on="2026-11-25")
    predicted = predicted_receipts(*_history(), open_invoices, START)
    assert predicted["due_on"].tolist() == ["2026-11-25"]
    assert predicted["amount"].tolist() == [1000.5]


def test_no_open_invoices_gives_no_rows():
    assert predicted_receipts(*_history(), _open(), START).empty


@pytest.mark.parametrize(
    ("history", "open_rows", "match"),
    [
        # Negative days: a receipt dated before its invoice.
        (lambda inv, rec: (inv, rec.assign(received_on=["2026-02-01", *rec["received_on"][1:]])), [],
         "before its invoice"),
        # Negative days: an open invoice issued after the window starts.
        (None, [("X-1", "Quickpay", "2026-11-03", 10.0)], "negative number of days old"),
        # Ambiguous matching.
        (None, [("Quickpay-paid-0", "Quickpay", "2026-10-26", 10.0)],
         r"both paid in the history and open: \['Quickpay-paid-0'\]"),
        (None, [("X-1", "Quickpay", "2026-10-26", 10.0), ("X-1", "Quickpay", "2026-10-27", 5.0)], "appear once"),
        (None, [("X-1", "quickpay ", "2026-10-26", 10.0)], r"differ only in case or spacing: \[\['Quickpay', 'quickpay '\]\]"),
        (lambda inv, rec: (inv, rec.assign(invoice=["nope", *rec["invoice"][1:]])), [], "not in invoices"),
        (lambda inv, rec: (inv.drop(columns="customer"), rec), [], "invoices needs a customer column"),
        (lambda inv, rec: (inv.assign(customer=[" ", *inv["customer"][1:]]), rec), [], "every invoices row needs a customer"),
        (None, [("X-1", None, "2026-10-26", 10.0)], "every open_invoices row needs a customer"),
        # Amounts and dates that cannot be placed.
        (None, [("X-1", "Quickpay", "2026-10-26", 0.0)], "finite number above 0"),
        (None, [("X-1", "Quickpay", "2026-10-26", float("inf"))], "finite number above 0"),
        (None, [("X-1", "Quickpay", None, 10.0)], "needs an issued_on date"),
        # Rows that would be unnamed, read as numbers they are not, or named twice.
        (None, [(None, "Quickpay", "2026-10-26", 10.0)], "needs its invoice"),
        (None, [(" ", "Quickpay", "2026-10-26", 10.0)], "needs its invoice"),
        (None, [("X-1", "Quickpay", "2026-10-26", True)], "finite number above 0"),
        (None, [(1, "Quickpay", "2026-10-26", 10.0), ("1", "Quickpay", "2026-10-27", 5.0)], "appear once"),
        (None, [("X-1", "Quickpay", "26/10/2026", 10.0)], "ISO date"),
    ],
)
def test_records_that_cannot_be_placed_without_guessing_are_refused(history, open_rows, match):
    invoices, receipts = _history()
    if history is not None:
        invoices, receipts = history(invoices, receipts)
    with pytest.raises(ValueError, match=match):
        predicted_receipts(invoices, receipts, _open(*open_rows), START)


def test_open_invoices_with_a_repeated_index_label_are_refused():
    # Frames joined without ignore_index repeat labels; joining the forecast on
    # them would give 4 rows for these 2 invoices and overstate the ledger.
    open_invoices = _open(("Q-1", "Quickpay", "2026-10-26", 1000.0), ("Q-2", "Quickpay", "2026-10-26", 500.0))
    open_invoices.index = [0, 0]
    with pytest.raises(ValueError, match="unique index"):
        predicted_receipts(*_history(), open_invoices, START)


def test_a_missing_amount_in_a_nullable_column_is_refused():
    # Float64's missing value makes the finite check missing too, which .all() skips.
    open_invoices = _open(("Q-1", "Quickpay", "2026-10-26", 1000.0), ("Q-2", "Quickpay", "2026-10-26", 500.0))
    open_invoices["amount"] = pd.array([1000.0, pd.NA], dtype="Float64")
    with pytest.raises(ValueError, match="finite number above 0"):
        predicted_receipts(*_history(), open_invoices, START)
    invoices, receipts = _history()
    invoices["amount"] = pd.array([pd.NA, *invoices["amount"][1:]], dtype="Float64")
    with pytest.raises(ValueError, match="finite number above 0"):
        predicted_receipts(invoices, receipts, _open(), START)


def test_open_invoices_without_the_columns_or_a_window_are_refused():
    with pytest.raises(ValueError, match=r"missing \['issued_on'\]"):
        predicted_receipts(*_history(), _open().drop(columns="issued_on"), START)
    for weeks in (0, 1.5, True):
        with pytest.raises(ValueError, match="weeks must be a whole number of at least 1"):
            predicted_receipts(*_history(), _open(), START, weeks=weeks)  # type: ignore[arg-type]


@pytest.mark.parametrize("start", [datetime(2026, 11, 2, 9, 30), pd.Timestamp("2026-11-02 17:00")])
def test_a_datetime_window_start_counts_from_its_date(start):
    open_invoices = _open(("Q-1", "Quickpay", "2026-10-26", 1000.0), ("S-1", "Slowpay", "2026-11-02", 5000.0))
    expected = predicted_receipts(*_history(), open_invoices, START)
    pd.testing.assert_frame_equal(predicted_receipts(*_history(), open_invoices, start), expected)


@pytest.mark.parametrize("column", ["week", "basis"])
def test_open_invoices_with_a_column_the_forecast_adds_are_refused(column):
    # Overwriting or renaming the caller's column would hide which value is whose.
    open_invoices = _open(("Q-1", "Quickpay", "2026-10-26", 1000.0)).assign(**{column: 3})
    with pytest.raises(ValueError, match=rf"already has columns \['{column}'\], which the forecast adds"):
        predicted_receipts(*_history(), open_invoices, START)


def _random_case(rng: random.Random) -> tuple[dict[str, list[int]], pd.DataFrame]:
    customers = [f"Customer {n}" for n in range(rng.randint(1, 4))]
    paid = {customer: [rng.randint(0, 120) for _ in range(rng.randint(1, 9))] for customer in customers}
    rows = [(f"open-{n}", rng.choice(customers), (START - timedelta(days=rng.randint(0, 150))).isoformat(),
             round(rng.uniform(0.01, 50_000), 2)) for n in range(rng.randint(0, 12))]
    return paid, _open(*rows)


@pytest.mark.parametrize("seed", range(200))
def test_cash_in_never_exceeds_what_is_owed_and_the_ledger_reconciles(seed):
    rng = random.Random(seed)
    paid, open_invoices = _random_case(rng)
    weeks = rng.randint(1, 13)
    predicted = predicted_receipts(*_history(paid), open_invoices, START, weeks=weeks)
    # Every ledger row once, in order, with its amount.
    assert predicted["invoice"].tolist() == open_invoices["invoice"].tolist()
    assert math.fsum(predicted["amount"]) == pytest.approx(math.fsum(open_invoices["amount"]))
    flows = predicted_receipt_flows(predicted)
    forecast = cash13_forecast(Cash13Config(opening_cash=0.0, weeks=weeks, receipts=flows))
    placed = predicted[predicted["week"].notna()]
    still_owed = predicted[predicted["week"].isna()]
    assert forecast["receipts"].sum() == pytest.approx(math.fsum(placed["amount"]))
    assert forecast["receipts"].sum() <= math.fsum(open_invoices["amount"]) + 1e-6
    assert math.fsum(placed["amount"]) + math.fsum(still_owed["amount"]) == pytest.approx(
        math.fsum(open_invoices["amount"]))
    for customer, rows in predicted.groupby("customer"):
        cash_in = sum(flow.amount for flow in flows if flow.name.split(": ")[0].endswith(f" {customer}"))
        assert cash_in <= math.fsum(rows["amount"]) + 1e-6
    # A forecast date is never before the window, and comes from at least 6 paid invoices.
    for row in placed.itertuples():
        assert row.expected_on >= START
        assert row.sample_size >= MIN_SAMPLE
        assert row.days_to_pay >= row.age_days


def _days_late_history(paid_late: dict[str, list[int]], *, terms: int = 30) -> tuple[pd.DataFrame, pd.DataFrame]:
    invoices, receipts = [], []
    for customer, all_late in paid_late.items():
        for number, late in enumerate(all_late):
            invoice = f"{customer}-dl-{number}"
            issued = date(2026, 3, 1) + timedelta(days=7 * number)
            due = issued + timedelta(days=terms)
            cleared = due + timedelta(days=late)
            invoices.append(
                {
                    "invoice": invoice,
                    "customer": customer,
                    "issued_on": issued.isoformat(),
                    "due_on": due.isoformat(),
                    "amount": 1000.0,
                }
            )
            # Partial receipts: full settlement is the latest receipt date.
            receipts.append({"invoice": invoice, "received_on": issued.isoformat(), "amount": 250.0})
            receipts.append({"invoice": invoice, "received_on": cleared.isoformat(), "amount": 750.0})
    return pd.DataFrame(invoices), pd.DataFrame(receipts)


def _open_with_due(*rows) -> pd.DataFrame:
    return pd.DataFrame(rows, columns=["invoice", "customer", "issued_on", "due_on", "amount"])


def test_days_late_conditional_survival_customer_pooled_and_fallback():
    # EarlyPay pays early (-5 to +2), SlowPay pays late (+10 to +30), MixCo has 5 >= 0 and 10 < 0.
    history = _days_late_history(
        {
            "EarlyPay": [-5, -3, -2, -1, 0, 2],
            "SlowPay": [10, 12, 15, 20, 25, 30],
            "MixCo": [-10, -8, -6, -4, -2, 0, 1, 2, 3, 4],
        }
    )
    open_df = _open_with_due(
        # Due in 10 days (a = -10): all 6 of EarlyPay have L >= -10 -> median 3rd of 6 = -2 -> expected 10 Nov (week 2).
        # Not floored at START even though historical payments are early!
        ("E-1", "EarlyPay", "2026-10-13", "2026-11-12", 1000.0),
        # Due today (a = 0): MixCo has only 5 observations >= 0 (< 6), so falls back to pooled >= 0!
        # Pooled >= 0: EarlyPay [0, 2], SlowPay [10, 12, 15, 20, 25, 30], MixCo [0, 1, 2, 3, 4] -> 13 values.
        # Sorted: [0, 0, 1, 2, 2, 3, 4, 10, 12, 15, 20, 25, 30]; 7th of 13 = 4 days -> 6 Nov (week 1).
        ("M-1", "MixCo", "2026-10-03", "2026-11-02", 2000.0),
        # Overdue by 10 days (a = +10): SlowPay has exactly 6 observations >= 10 -> median 3rd of 6 = 15 -> 7 Nov (week 1).
        ("S-1", "SlowPay", "2026-09-23", "2026-10-23", 3000.0),
        # Overdue by 40 days (a = +40): 0 observations >= 40 -> fallback to week 1 (START).
        ("S-2", "SlowPay", "2026-08-24", "2026-09-23", 4000.0),
        # Not-yet-due invoice with insufficient history when pooled has < 6: test separately below.
    )
    predicted = predicted_receipts(*history, open_df, START)
    assert "days_late" in predicted.columns
    assert "days_to_pay" not in predicted.columns
    assert predicted["days_overdue"].tolist() == [-10, 0, 10, 40]
    assert predicted["basis"].tolist() == ["customer", "all customers", "customer", "none"]
    assert predicted["sample_size"].tolist() == [6, 13, 6, 0]
    assert predicted["days_late"].tolist() == [-2, 4, 15, pd.NA]
    assert predicted["expected_on"].tolist() == [date(2026, 11, 10), date(2026, 11, 6), date(2026, 11, 7), START]
    assert predicted["week"].tolist() == [2, 1, 1, 1]
    assert predicted["fallback_reason"].isna().tolist() == [True, True, True, False]
    assert predicted["fallback_reason"].iloc[3] == "insufficient_conditional_history"

    flows = predicted_receipt_flows(predicted)
    assert len(flows) == 4
    assert "E-1 EarlyPay: -2 days late, the median of 6 paid invoices from EarlyPay with lateness >= -10 days" == flows[0].name
    assert "all customers" in flows[1].name
    assert flows[3].name == "S-2 SlowPay: due-date fallback (insufficient_conditional_history; due 2026-09-23)"


def test_days_late_fallback_not_yet_due_uses_due_date_and_respects_window():
    # Only 3 paid invoices total -> insufficient history for every open invoice.
    history = _days_late_history({"Tiny": [0, 5, 10]})
    open_df = _open_with_due(
        ("T-1", "Tiny", "2026-10-20", date(2026, 11, 19), 500.0),  # due week 3 -> placed in week 3
        ("T-2", "Tiny", "2026-10-20", "2027-03-01", 800.0),  # due after 13-week window -> week is NA
    )
    predicted = predicted_receipts(*history, open_df, START, weeks=13)
    assert predicted["basis"].tolist() == ["none", "none"]
    assert predicted["expected_on"].tolist() == [date(2026, 11, 19), date(2027, 3, 1)]
    assert predicted["week"].tolist() == [3, pd.NA]
    flows = predicted_receipt_flows(predicted)
    assert len(flows) == 1
    assert flows[0].start_week == 3
    assert "due 2026-11-19" in flows[0].name


@pytest.mark.parametrize(
    ("bad_invoices", "bad_open", "match"),
    [
        # Missing due_on in open_invoices when invoices has due_on
        (None, _open(("A-1", "Alpha", "2026-10-01", 100.0)), "open_invoices needs columns.*due_on"),
        # NaN due_on in invoices
        ({"due_on": None}, _open_with_due(("A-1", "Alpha", "2026-10-01", "2026-10-31", 100.0)), "every invoices row needs a due_on"),
        # due_on < issued_on in invoices
        ({"due_on": "2026-02-01"}, _open_with_due(("A-1", "Alpha", "2026-10-01", "2026-10-31", 100.0)), "an invoice has due_on before issued_on"),
        # NaN due_on in open_invoices
        (None, _open_with_due(("A-1", "Alpha", "2026-10-01", None, 100.0)), "every open_invoices row needs a due_on"),
        # due_on < issued_on in open_invoices
        (None, _open_with_due(("A-1", "Alpha", "2026-10-15", "2026-10-10", 100.0)), "an open invoice has due_on before issued_on"),
    ],
)
def test_days_late_validation_errors(bad_invoices, bad_open, match):
    invoices, receipts = _days_late_history({"Alpha": [0] * 6})
    if bad_invoices:
        for col, val in bad_invoices.items():
            invoices.loc[0, col] = val
    with pytest.raises(ValueError, match=match):
        predicted_receipts(invoices, receipts, bad_open, START)


def _cutoff_fixture(
    sixth_receipts: list[tuple[str, float]] | None = None,
    sixth_due: date = date(2026, 10, 13),
) -> tuple[pd.DataFrame, pd.DataFrame, pd.DataFrame]:
    """5 pre-cutoff comparable invoices at +21 days late, plus an optional 6th invoice."""
    invoices: list[dict[str, object]] = []
    receipts: list[dict[str, object]] = []
    for i in range(5):
        issued = date(2026, 6, 1) + timedelta(days=14 * i)
        due = issued + timedelta(days=14)
        cleared = due + timedelta(days=21)
        inv_id = f"D-{i + 1}"
        invoices.append(
            {"invoice": inv_id, "customer": "Draynor", "issued_on": issued.isoformat(),
             "due_on": due.isoformat(), "amount": 1000.0}
        )
        receipts.append({"invoice": inv_id, "received_on": cleared.isoformat(), "amount": 1000.0})
    if sixth_receipts is not None:
        sixth_issued = sixth_due - timedelta(days=14)
        invoices.append(
            {"invoice": "D-6", "customer": "Draynor", "issued_on": sixth_issued.isoformat(),
             "due_on": sixth_due.isoformat(), "amount": 1000.0}
        )
        for received_on, amount in sixth_receipts:
            receipts.append({"invoice": "D-6", "received_on": received_on, "amount": amount})
    open_df = _open_with_due(("OPEN-D", "Draynor", "2026-10-01", "2026-10-31", 5000.0))
    return pd.DataFrame(invoices), pd.DataFrame(receipts), open_df


def test_days_late_paid_history_cutoff_excludes_post_snapshot_and_boundary_clearances():
    # Baseline: 5 comparable pre-cutoff paid invoices (< MIN_SAMPLE) -> fallback week 1.
    base = predicted_receipts(*_cutoff_fixture(), START)
    assert base["week"].tolist() == [1]
    assert base["basis"].tolist() == ["none"]
    assert base["sample_size"].tolist() == [5]
    assert base.attrs["paid_history_cutoff"] == "2026-11-01"
    assert base.attrs["eligible_paid_count"] == 5
    assert base.attrs["excluded_future_clearances"] == 0

    # 6th comparable invoice clears after cutoff (2026-11-03) -> excluded, still week 1.
    after = predicted_receipts(*_cutoff_fixture([("2026-11-03", 1000.0)], date(2026, 10, 13)), START)
    assert after["week"].tolist() == [1]
    assert after["basis"].tolist() == ["none"]
    assert after["sample_size"].tolist() == [5]
    assert after.attrs["eligible_paid_count"] == 5
    assert after.attrs["excluded_future_clearances"] == 1

    # 6th comparable invoice clears on window_start (2026-11-02, after opening snapshot 2026-11-01) -> excluded.
    on_start = predicted_receipts(*_cutoff_fixture([("2026-11-02", 1000.0)], date(2026, 10, 12)), START)
    assert on_start["week"].tolist() == [1]
    assert on_start["basis"].tolist() == ["none"]
    assert on_start["sample_size"].tolist() == [5]
    assert on_start.attrs["eligible_paid_count"] == 5
    assert on_start.attrs["excluded_future_clearances"] == 1

    # 6th comparable invoice clears on the opening snapshot cutoff (2026-11-01) -> included, median at week 3.
    on_cutoff = predicted_receipts(*_cutoff_fixture([("2026-11-01", 1000.0)], date(2026, 10, 11)), START)
    assert on_cutoff["week"].tolist() == [3]
    assert on_cutoff["basis"].tolist() == ["customer"]
    assert on_cutoff["sample_size"].tolist() == [6]
    assert on_cutoff["expected_on"].tolist() == [date(2026, 11, 21)]
    assert on_cutoff.attrs["eligible_paid_count"] == 6
    assert on_cutoff.attrs["excluded_future_clearances"] == 0

    # Pre-cutoff instalment + post-cutoff final receipt -> NOT fully settled before cutoff, still week 1.
    instalments = predicted_receipts(
        *_cutoff_fixture([("2026-10-20", 400.0), ("2026-11-03", 600.0)], date(2026, 10, 13)), START
    )
    assert instalments["week"].tolist() == [1]
    assert instalments["basis"].tolist() == ["none"]
    assert instalments["sample_size"].tolist() == [5]
    assert instalments.attrs["eligible_paid_count"] == 5
    assert instalments.attrs["excluded_future_clearances"] == 1


def test_days_to_pay_cutoff_and_open_invoice_cleared_later_allowed():
    inv, rec, _ = _cutoff_fixture([("2026-11-03", 1000.0)], date(2026, 10, 13))
    inv_no_due = inv.drop(columns="due_on")
    # Also include an invoice that was open at the snapshot and paid after window_start.
    inv_with_later = pd.concat(
        [inv_no_due, pd.DataFrame([{"invoice": "OPEN-D", "customer": "Draynor", "issued_on": "2026-10-01", "amount": 5000.0}])],
        ignore_index=True,
    )
    rec_with_later = pd.concat(
        [rec, pd.DataFrame([{"invoice": "OPEN-D", "received_on": "2026-11-05", "amount": 5000.0}])],
        ignore_index=True,
    )
    open_no_due = _open(("OPEN-D", "Draynor", "2026-10-01", 5000.0))
    predicted = predicted_receipts(inv_with_later, rec_with_later, open_no_due, START)
    assert predicted["basis"].tolist() == ["none"]
    assert predicted["sample_size"].tolist() == [5]
    assert predicted.attrs["eligible_paid_count"] == 5
    assert predicted.attrs["excluded_future_clearances"] == 2


def test_days_late_cross_cutoff_overlap_and_pre_cutoff_rejection():
    # A $1,000 invoice receives $400 before cutoff and $600 after cutoff, so $600 remains open at snapshot.
    inv, rec, _ = _cutoff_fixture([("2026-10-20", 400.0), ("2026-11-05", 600.0)], date(2026, 10, 13))
    open_partial = _open_with_due(("D-6", "Draynor", "2026-09-29", "2026-10-13", 600.0))
    predicted = predicted_receipts(inv, rec, open_partial, START)
    assert predicted["amount"].tolist() == [600.0]
    assert predicted["basis"].tolist() == ["none"]
    assert predicted["week"].tolist() == [1]
    assert predicted.attrs["eligible_paid_count"] == 5
    assert predicted.attrs["excluded_future_clearances"] == 1
    flows = predicted_receipt_flows(predicted)
    assert [(f.start_week, f.amount) for f in flows] == [(1, 600.0)]

    # An invoice already cleared before cutoff must still be rejected as both paid and open.
    open_pre_cutoff = _open_with_due(("D-1", "Draynor", "2026-06-01", "2026-06-15", 1000.0))
    with pytest.raises(ValueError, match="invoices are both paid in the history and open"):
        predicted_receipts(inv, rec, open_pre_cutoff, START)


def test_all_history_excluded_after_cutoff_in_both_modes():
    inv = pd.DataFrame(
        [
            {"invoice": "F-1", "customer": "Draynor", "issued_on": "2026-10-01", "due_on": "2026-10-15", "amount": 500.0},
            {"invoice": "F-2", "customer": "Draynor", "issued_on": "2026-10-05", "due_on": "2026-10-19", "amount": 750.0},
        ]
    )
    rec = pd.DataFrame(
        [
            {"invoice": "F-1", "received_on": "2026-11-02", "amount": 500.0},
            {"invoice": "F-2", "received_on": "2026-11-06", "amount": 750.0},
        ]
    )
    open_due = _open_with_due(("OPEN-1", "Draynor", "2026-10-20", "2026-11-16", 1200.0))
    days_late = predicted_receipts(inv, rec, open_due, START)
    assert days_late["basis"].tolist() == ["none"]
    assert days_late["sample_size"].tolist() == [0]
    assert days_late["fallback_reason"].tolist() == ["insufficient_conditional_history"]
    assert days_late["expected_on"].tolist() == [date(2026, 11, 16)]
    assert days_late["week"].tolist() == [3]
    assert days_late.attrs["paid_history_cutoff"] == "2026-11-01"
    assert days_late.attrs["eligible_paid_count"] == 0
    assert days_late.attrs["excluded_future_clearances"] == 2

    open_no_due = _open(("OPEN-1", "Draynor", "2026-10-20", 1200.0))
    days_to_pay = predicted_receipts(inv.drop(columns="due_on"), rec, open_no_due, START)
    assert days_to_pay["basis"].tolist() == ["none"]
    assert days_to_pay["sample_size"].tolist() == [0]
    assert days_to_pay["week"].isna().all()
    assert days_to_pay["expected_on"].tolist() == [None]
    assert days_to_pay.attrs["paid_history_cutoff"] == "2026-11-01"
    assert days_to_pay.attrs["eligible_paid_count"] == 0
    assert days_to_pay.attrs["excluded_future_clearances"] == 2


def test_customer_spelling_validation_ignores_excluded_future_history_only():
    inv, rec, open_df = _cutoff_fixture([("2026-11-05", 1000.0)], date(2026, 10, 13))
    # Spelling clash solely inside an excluded post-cutoff invoice does not fail under snapshot semantics.
    inv_excluded_clash = inv.copy()
    inv_excluded_clash.loc[inv_excluded_clash["invoice"] == "D-6", "customer"] = "draynor"
    predicted = predicted_receipts(inv_excluded_clash, rec, open_df, START)
    assert predicted.attrs["eligible_paid_count"] == 5
    assert predicted.attrs["excluded_future_clearances"] == 1

    # Spelling clash inside eligible pre-cutoff history still fails.
    inv_eligible_clash = inv.copy()
    inv_eligible_clash.loc[inv_eligible_clash["invoice"] == "D-1", "customer"] = "draynor"
    with pytest.raises(ValueError, match="customer names differ only in case or spacing"):
        predicted_receipts(inv_eligible_clash, rec, open_df, START)


def test_presorted_lookup_matches_filter_and_sort_reference_in_both_modes():
    def ref_median(history: list[tuple[str, int]], customer: str, threshold: int) -> tuple[str, int, int | None]:
        own = sorted(v for c, v in history if c == customer and v >= threshold)
        if len(own) >= MIN_SAMPLE:
            return "customer", len(own), own[math.ceil(len(own) * 50 / 100) - 1]
        pooled = sorted(v for _, v in history if v >= threshold)
        if len(pooled) < MIN_SAMPLE:
            return "none", len(pooled), None
        return "all customers", len(pooled), pooled[math.ceil(len(pooled) * 50 / 100) - 1]

    rng = random.Random(20261226)
    paid_days = {
        "Alpha": [rng.randint(0, 60) for _ in range(10)],
        "Beta": [rng.randint(0, 60) for _ in range(5)],
        "Gamma": [rng.randint(15, 75) for _ in range(8)],
    }
    inv, rec = _history(paid_days)
    open_no_due = _open(
        ("O-1", "Alpha", (START - timedelta(days=5)).isoformat(), 100.0),
        ("O-2", "Beta", (START - timedelta(days=10)).isoformat(), 200.0),
        ("O-3", "Unseen", (START - timedelta(days=12)).isoformat(), 300.0),
        ("O-4", "Gamma", (START - timedelta(days=90)).isoformat(), 400.0),
    )
    dtp_hist = [(c, d) for c, ds in paid_days.items() for d in ds]
    got_dtp = predicted_receipts(inv, rec, open_no_due, START)
    for row in got_dtp.itertuples(index=False):
        basis, size, val = ref_median(dtp_hist, row.customer, row.age_days)
        assert row.basis == basis
        assert row.sample_size == size
        assert (pd.isna(row.days_to_pay) and val is None) or row.days_to_pay == val

    paid_late = {
        "Alpha": [rng.randint(-10, 30) for _ in range(10)],
        "Beta": [rng.randint(-10, 30) for _ in range(5)],
        "Gamma": [rng.randint(0, 40) for _ in range(8)],
    }
    inv_dl, rec_dl = _days_late_history(paid_late)
    open_due = _open_with_due(
        ("O-1", "Alpha", (START - timedelta(days=40)).isoformat(), (START - timedelta(days=10)).isoformat(), 100.0),
        ("O-2", "Beta", (START - timedelta(days=30)).isoformat(), START.isoformat(), 200.0),
        ("O-3", "Unseen", (START - timedelta(days=20)).isoformat(), (START + timedelta(days=10)).isoformat(), 300.0),
        ("O-4", "Gamma", (START - timedelta(days=90)).isoformat(), (START - timedelta(days=60)).isoformat(), 400.0),
    )
    dl_hist = [(c, d) for c, ds in paid_late.items() for d in ds]
    got_dl = predicted_receipts(inv_dl, rec_dl, open_due, START)
    for row in got_dl.itertuples(index=False):
        basis, size, val = ref_median(dl_hist, row.customer, row.days_overdue)
        assert row.basis == basis
        assert row.sample_size == size
        assert (pd.isna(row.days_late) and val is None) or row.days_late == val


def test_same_day_terms_agree_at_the_sample_limit_and_diverge_below_it() -> None:
    invoices, receipts = _days_late_history({"Cedar": [2, 2, 4, 6, 7, 8]}, terms=0)
    opened = _open_with_due(
        ("six", "Cedar", "2026-10-31", "2026-10-31", 100),
        ("four", "Cedar", "2026-10-30", "2026-10-30", 200),
    )
    opened.index = pd.Index([9, 3], name="line")
    issued = predicted_receipts(invoices.drop(columns="due_on"), receipts, opened, START)
    due = predicted_receipts(invoices, receipts, opened, START)
    for result in (issued, due):
        assert result.index.equals(opened.index)
        assert result["sample_size"].tolist() == [6, 4]
        assert result["basis"].tolist() == ["customer", "none"]
        assert result.at[9, "expected_on"] == date(2026, 11, 4)
    assert issued.at[3, "expected_on"] is None
    assert due.at[3, "expected_on"] == START
    assert [flow.amount for flow in predicted_receipt_flows(issued)] == [100]
    assert [flow.amount for flow in predicted_receipt_flows(due)] == [100, 200]
