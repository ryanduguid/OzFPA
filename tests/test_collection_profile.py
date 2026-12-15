# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Receivables collected by a stated profile instead of a days-based balance.

A collection profile gives the share of each month's revenue received in that
month and each following month; the shares add up to one, so every dollar
recognised is collected exactly once. Opening receivables follow their own
profile. Shares that fall after the forecast's last month stay in closing
receivables. Expected figures are worked out by hand in each test.
"""

import pandas as pd
import pydantic
import pytest

from pyfpa.config.schemas import EntityConfig
from pyfpa.excel.model_workbook import model_to_excel
from pyfpa.models.working_capital import (
    collection_profile_from_history,
    working_capital_from_config,
)


def _config(working_capital: dict, *, ar: float = 0.0) -> EntityConfig:
    return EntityConfig.model_validate({
        "name": "Profile", "start_month": "2026-07", "horizon_months": 12, "tax_rate": 0.25,
        "channels": [{"name": "C", "annual_revenue": 1200.0, "seasonality": [1.0] * 12, "cogs_pct": 0.0}],
        "working_capital": {"dpo_days": 0, "dio_days": 0, **working_capital},
        "opening_balances": {"ar": ar},
    })


def _frames(revenue: list[float]) -> tuple[pd.DataFrame, pd.DataFrame]:
    months = pd.period_range("2026-07", periods=len(revenue), freq="M")
    return pd.DataFrame({"total": revenue}, index=months), pd.DataFrame({"total": [0.0] * len(revenue)}, index=months)


def test_each_months_revenue_is_collected_by_the_profile():
    # Receipts: Jul 0.5*100 = 50; Aug 0.5*200 + 0.3*100 = 130;
    # Sep 0.5*300 + 0.3*200 + 0.2*100 = 230; Oct 0.3*300 + 0.2*200 = 130.
    revenue, cogs = _frames([100, 200, 300, 0])
    df = working_capital_from_config(_config({"collection_profile": [0.5, 0.3, 0.2]}), revenue, cogs)
    receipts = revenue["total"] - df["d_ar"]
    assert receipts.round(6).tolist() == [50.0, 130.0, 230.0, 130.0]
    # The last 0.2 of September's 300 falls after October and stays owed.
    assert df["ar"].round(6).tolist() == [50.0, 120.0, 190.0, 60.0]
    assert df["wc_cash_impact"].round(6).tolist() == [-50.0, -70.0, -70.0, 130.0]


def test_collections_after_the_last_month_stay_in_closing_receivables():
    revenue, cogs = _frames([100, 100])
    df = working_capital_from_config(_config({"collection_profile": [0.0, 0.0, 1.0]}), revenue, cogs)
    assert df["ar"].round(6).tolist() == [100.0, 200.0]


def test_opening_receivables_follow_their_own_profile():
    revenue, cogs = _frames([0, 0, 0])
    config = _config({"collection_profile": [1.0], "opening_ar_collection_profile": [0.6, 0.4]}, ar=1000.0)
    df = working_capital_from_config(config, revenue, cogs)
    assert (revenue["total"] - df["d_ar"]).round(6).tolist() == [600.0, 400.0, 0.0]
    assert df["ar"].round(6).tolist() == [400.0, 0.0, 0.0]


def test_collecting_everything_the_next_month_matches_thirty_days():
    # A [0, 1] profile with opening receivables collected in the first month is the
    # days model at DSO 30 for any revenue path, including sharp swings.
    revenue, cogs = _frames([100, 400, 50, 900, 0, 300])
    by_profile = working_capital_from_config(
        _config({"collection_profile": [0.0, 1.0], "opening_ar_collection_profile": [1.0]}, ar=80.0), revenue, cogs)
    by_days = working_capital_from_config(_config({"dso_days": 30}, ar=80.0), revenue, cogs)
    pd.testing.assert_series_equal(by_profile["wc_cash_impact"], by_days["wc_cash_impact"])
    pd.testing.assert_series_equal(by_profile["ar"], by_days["ar"])


@pytest.mark.parametrize(
    ("working_capital", "ar", "message"),
    [
        ({"collection_profile": [0.5, 0.3]}, 0.0, "add up to 1"),
        ({"collection_profile": [1.2, -0.2]}, 0.0, "greater than or equal to 0"),
        ({"collection_profile": [float("nan"), 1.0]}, 0.0, "finite"),
        ({"collection_profile": []}, 0.0, "at least 1"),
        ({"dso_days": 30, "collection_profile": [1.0]}, 0.0, "not both"),
        ({}, 0.0, "dso_days or collection_profile"),
        ({"dso_days": 30, "opening_ar_collection_profile": [1.0]}, 50.0, "only with collection_profile"),
        ({"collection_profile": [1.0]}, 50.0, "opening_ar_collection_profile"),
        ({"collection_profile": [1.0], "opening_ar_collection_profile": [0.5]}, 50.0, "add up to 1"),
    ],
)
def test_a_profile_that_would_lose_or_double_count_revenue_is_refused(working_capital, ar, message):
    with pytest.raises(pydantic.ValidationError, match=message):
        _config(working_capital, ar=ar)


def test_the_excel_export_refuses_a_profile_before_writing_anything(tmp_path):
    path = tmp_path / "profile.xlsx"
    with pytest.raises(ValueError, match="collection_profile"):
        model_to_excel(_config({"collection_profile": [0.5, 0.5]}), path)
    assert not path.exists()


# Fabricated history with known lags. A (1,000, issued 10 July) is paid on 25 July,
# lag 0; B (2,000, 20 July) on 15 August, lag 1; C (1,000, 5 August) half on
# 1 September, lag 1, and half on 3 October, lag 2. Of 4,000 invoiced: 1,000 at lag 0,
# 2,500 at lag 1 and 500 at lag 2.
def _history() -> tuple[pd.DataFrame, pd.DataFrame]:
    invoices = pd.DataFrame({"invoice": ["A", "B", "C"], "amount": [1000.0, 2000.0, 1000.0],
                             "issued_on": ["2026-07-10", "2026-07-20", "2026-08-05"]})
    receipts = pd.DataFrame({"invoice": ["A", "B", "C", "C"], "amount": [1000.0, 2000.0, 500.0, 500.0],
                             "received_on": ["2026-07-25", "2026-08-15", "2026-09-01", "2026-10-03"]})
    return invoices, receipts


def test_a_profile_is_measured_from_the_months_each_invoice_was_paid_in():
    profile = collection_profile_from_history(*_history())
    assert profile == pytest.approx([0.25, 0.625, 0.125])
    # The measured profile is a valid stated one, and collects as stated.
    revenue, cogs = _frames([4000, 0, 0])
    df = working_capital_from_config(_config({"collection_profile": profile}), revenue, cogs)
    assert (revenue["total"] - df["d_ar"]).round(6).tolist() == [1000.0, 2500.0, 500.0]


def test_receipt_amounts_given_as_text_are_added_as_numbers():
    # Summed as text, '50' and '50' make '5050' and would pay this invoice in full.
    invoices = pd.DataFrame({"invoice": ["A"], "amount": [5050.0], "issued_on": ["2026-07-10"]})
    receipts = pd.DataFrame({"invoice": ["A", "A"], "amount": ["50", "50"],
                             "received_on": ["2026-07-20", "2026-08-20"]})
    with pytest.raises(ValueError, match="not paid to the cent"):
        collection_profile_from_history(invoices, receipts)
    paid = receipts.assign(amount=["5000", "50"])
    assert collection_profile_from_history(invoices, paid) == pytest.approx([5000 / 5050, 50 / 5050])


@pytest.mark.parametrize("amounts", [[1e16, 1.0], [1.0, 1e16]])
def test_rounding_the_receipt_total_cannot_hide_an_overpayment(amounts):
    invoices = pd.DataFrame({"invoice": ["A"], "issued_on": ["2026-01-01"], "amount": [1e16]})
    receipts = pd.DataFrame({"invoice": ["A", "A"], "received_on": "2026-01-02", "amount": amounts})
    with pytest.raises(ValueError, match="not paid to the cent"):
        collection_profile_from_history(invoices, receipts)


def test_a_payment_just_inside_half_a_cent_counts_but_the_boundary_does_not():
    invoices = pd.DataFrame({"invoice": ["A"], "issued_on": ["2026-01-01"], "amount": [0.01]})
    receipts = pd.DataFrame({"invoice": ["A", "A"], "received_on": "2026-01-02", "amount": [0.005, 2e-19]})
    assert collection_profile_from_history(invoices, receipts) == [1.0]
    with pytest.raises(ValueError, match="not paid to the cent"):
        collection_profile_from_history(invoices, receipts.iloc[:1])


def test_monthly_shares_are_independent_of_receipt_order():
    invoices = pd.DataFrame({"invoice": list("ABCD"), "issued_on": "2026-01-01", "amount": [1e16, 1, 1, 1e16]})
    receipts = invoices.drop(columns="issued_on").assign(received_on=["2026-01-01"] * 3 + ["2026-02-01"])
    for rows in (receipts, receipts.iloc[[1, 0, 2, 3]], receipts.iloc[::-1]):
        assert collection_profile_from_history(invoices, rows) == [(1e16 + 2) / 2e16, 0.5]


def test_even_a_small_invoice_needs_a_payment_and_an_id():
    invoices, receipts = _history()
    invoices.loc[3] = {"invoice": "D", "amount": 0.001, "issued_on": "2026-09-01"}
    with pytest.raises(ValueError, match="not paid to the cent"):
        collection_profile_from_history(invoices, receipts)
    invoices.loc[3, "invoice"] = None
    with pytest.raises(ValueError, match="invoice ID"):
        collection_profile_from_history(invoices, receipts)


@pytest.mark.parametrize("date", ["2026-01-01", "2026-02-01"])
def test_a_profile_cannot_use_an_overflowed_total(date):
    invoices = pd.DataFrame({"invoice": ["A", "B"], "issued_on": "2026-01-01", "amount": 1e308})
    receipts = pd.DataFrame({"invoice": ["A", "B"], "received_on": ["2026-01-01", date], "amount": 1e308})
    with pytest.raises(ValueError, match="total receipts must be finite"):
        collection_profile_from_history(invoices, receipts)
    with pytest.raises(ValueError, match="invoice balance must be finite"):
        collection_profile_from_history(invoices, pd.concat([receipts] * 3))


def test_a_day_first_text_date_is_refused():
    # pandas reads '05/08/2026' month first, as 8 May rather than 5 August.
    invoices, receipts = _history()
    with pytest.raises(ValueError, match="ISO date"):
        collection_profile_from_history(invoices.assign(issued_on=["2026-07-10", "2026-07-20", "05/08/2026"]),
                                        receipts)


def test_a_partly_paid_invoice_is_refused():
    invoices, receipts = _history()
    with pytest.raises(ValueError, match=r"not paid to the cent: \['C'\]"):
        collection_profile_from_history(invoices, receipts.iloc[:3])


@pytest.mark.parametrize(
    ("change", "match"),
    [
        (lambda inv, rec: (inv, rec.assign(received_on=["2026-07-09", *rec["received_on"][1:]])), "before its invoice"),
        (lambda inv, rec: (inv, rec.assign(invoice=["A", "B", "C", "D"])), "not in invoices"),
        (lambda inv, rec: (inv.assign(invoice=["A", "A", "C"]), rec), "appear once"),
        (lambda inv, rec: (inv.assign(amount=[1000.0, float("nan"), 1000.0]), rec), "finite number above 0"),
        (lambda inv, rec: (inv, rec.assign(amount=[1000.0, 2000.0, 0.0, 1000.0])), "finite number above 0"),
        (lambda inv, rec: (inv, rec.iloc[:0]), "must have rows"),
        (lambda inv, rec: (inv.assign(issued_on=["2026-07-10", None, "2026-08-05"]), rec), "row needs a issued_on date"),
        (lambda inv, rec: (inv.drop(columns="issued_on"), rec), r"missing \['issued_on'\]"),
    ],
)
def test_history_that_cannot_give_a_profile_is_refused(change, match):
    with pytest.raises(ValueError, match=match):
        collection_profile_from_history(*change(*_history()))
