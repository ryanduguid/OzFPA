# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Structural review controls for a monthly forecast frame.

Each mutation below changes one field that takes part in exactly one control,
so the review must report exactly that control, for exactly that month, and
nothing else. The forecast comes from cashflow_from_config, whose frame the
controls describe; a generated company model that returns the same columns
can be reviewed the same way.
"""

import math
from pathlib import Path

import numpy as np
import pandas as pd
import pytest

from pyfpa.analysis.forecast_review import Status, review_forecast
from pyfpa.config.loader import load_config
from pyfpa.config.schemas import IncomeTaxConfig
from pyfpa.models.cashflow import cashflow_from_config


@pytest.fixture
def forecast(sample_config):
    return cashflow_from_config(sample_config)


def codes(review):
    return [(f.code, f.status, f.period) for f in review.findings]


def test_a_forecast_from_the_engine_has_no_findings(sample_config, forecast):
    review = review_forecast(forecast, sample_config)
    assert review.findings == ()
    assert not review.failed


def test_the_shipped_ridgeline_forecast_reviews_clean():
    config = load_config(Path(__file__).resolve().parents[1] / "examples" / "ridgeline" / "config.yaml")
    assert review_forecast(cashflow_from_config(config), config).findings == ()


@pytest.mark.parametrize(
    ("column", "code"),
    [
        ("revenue", "FR-IDENTITY-GROSS-PROFIT"),
        ("opex", "FR-IDENTITY-EBITDA"),
        ("interest", "FR-IDENTITY-PRETAX-INCOME"),
        ("tax", "FR-IDENTITY-NET-INCOME"),
        ("wc_cash_impact", "FR-IDENTITY-OPERATING-CASH-FLOW"),
        ("capex", "FR-IDENTITY-FREE-CASH-FLOW"),
        ("principal", "FR-IDENTITY-CHANGE-IN-CASH"),
    ],
)
def test_one_changed_input_breaks_exactly_its_identity(sample_config, forecast, column, code):
    changed = forecast.copy()
    changed.loc[changed.index[2], column] += 1.0
    review = review_forecast(changed, sample_config)
    assert codes(review) == [(code, Status.FAIL, "2026-03")]
    [finding] = review.findings
    assert finding.observed is not None and finding.expected is not None
    assert abs(finding.observed - finding.expected) == pytest.approx(1.0)
    assert review.failed


def test_an_unrelated_column_cannot_change_integer_or_complex_findings(sample_config, forecast):
    cfg = sample_config.model_copy(update={"horizon_months": 1})
    frame = pd.DataFrame(0.0, index=forecast.index[:1], columns=forecast.columns)
    frame["ending_cash"] = cfg.opening_balances.cash
    frame["revenue"] = 2**53 + 1
    frame["cogs"] = 2**53
    review = review_forecast(frame, cfg)
    assert review == review_forecast(frame.assign(note="extra"), cfg)
    assert codes(review) == [("FR-IDENTITY-GROSS-PROFIT", Status.FAIL, "2026-01")]
    assert review.findings[0].expected == 1.0

    frame["revenue"] = 1j
    review = review_forecast(frame, cfg)
    assert review == review_forecast(frame.assign(note="extra"), cfg)
    assert codes(review) == [
        ("FR-NON-FINITE", Status.FAIL, "2026-01"),
        ("FR-IDENTITY-GROSS-PROFIT", Status.NOT_RUN, "2026-01"),
    ]


def test_both_optional_drivers_keep_the_same_findings_in_float_and_object_frames(sample_config):
    working = sample_config.working_capital.model_copy(update={
        "dso_days": None, "collection_profile": [0.5, 0.45], "bad_debt_share": 0.05, "write_off_after_months": 3,
    })
    cfg = sample_config.model_copy(update={
        "start_month": "2026-07", "working_capital": working, "income_tax": IncomeTaxConfig(),
    })
    frame = cashflow_from_config(cfg)
    assert review_forecast(frame, cfg).findings == ()
    assert review_forecast(frame.astype(object), cfg).findings == ()
    frame.loc[frame.index[1], "bad_debts"] += 1.0
    frame.loc[frame.index[0], "tax_paid"] += 1.0
    review = review_forecast(frame, cfg)
    assert review == review_forecast(frame.astype(object), cfg)
    assert codes(review) == [
        ("FR-IDENTITY-EBITDA", Status.FAIL, "2026-08"),
        ("FR-IDENTITY-OPERATING-CASH-FLOW", Status.FAIL, "2026-07"),
    ]


def test_a_break_in_the_last_closing_cash_is_a_roll_forward_failure(sample_config, forecast):
    changed = forecast.copy()
    changed.loc[changed.index[-1], "ending_cash"] += 5.0
    review = review_forecast(changed, sample_config)
    assert codes(review) == [("FR-CASH-ROLLFORWARD", Status.FAIL, "2026-12")]
    [finding] = review.findings
    assert finding.observed is not None and finding.expected is not None
    assert finding.observed - finding.expected == pytest.approx(5.0)


def test_the_first_month_rolls_forward_from_the_configured_opening_cash(sample_config, forecast):
    config = sample_config.model_copy(update={
        "opening_balances": sample_config.opening_balances.model_copy(update={"cash": 400.0}),
    })
    review = review_forecast(forecast, config)
    assert codes(review) == [("FR-CASH-ROLLFORWARD", Status.FAIL, "2026-01")]


def test_unvalidated_float32_opening_preserves_the_first_month_finding(sample_config, forecast):
    # model_copy skips validation. At 2**24 float32 cannot represent the next dollar.
    opening = sample_config.opening_balances.model_copy(update={"cash": np.float32(2**24)})
    cfg = sample_config.model_copy(update={"opening_balances": opening, "horizon_months": 1})
    frame = pd.DataFrame(0.0, index=forecast.index[:1], columns=forecast.columns)
    for column in ("wc_cash_impact", "operating_cash_flow", "free_cash_flow", "change_in_cash"):
        frame[column] = 1.0
    frame["ending_cash"] = 16_777_217.0
    assert codes(review_forecast(frame, cfg)) == [("FR-CASH-ROLLFORWARD", Status.FAIL, "2026-01")]

    ordinary = opening.model_copy(update={"cash": float(2**24)})
    standard = cfg.model_copy(update={"opening_balances": ordinary})
    assert review_forecast(frame, standard).findings == ()


def test_differences_inside_the_tolerance_are_not_findings(sample_config, forecast):
    changed = forecast.copy()
    changed.loc[changed.index[4], "revenue"] += 0.004
    assert review_forecast(changed, sample_config).findings == ()


@pytest.mark.parametrize(
    ("change", "detail"),
    [
        (lambda f: f.iloc[[0, 1, 1, *range(3, 12)]], "duplicate"),
        (lambda f: f.drop(f.index[5]), "missing"),
        (lambda f: f.iloc[1:], "start"),
        (lambda f: f.iloc[:-1], "length"),
        (lambda f: f.set_axis(pd.RangeIndex(len(f))), "monthly"),
        # Right months, right start and length, but April and May swapped.
        (lambda f: f.iloc[[0, 1, 2, 4, 3, *range(5, 12)]], "order"),
    ],
)
def test_a_malformed_month_index_fails_and_the_roll_forward_is_not_run(sample_config, forecast, change, detail):
    review = review_forecast(change(forecast), sample_config)
    index_findings = [f for f in review.findings if f.code == "FR-INDEX"]
    assert [f.status for f in index_findings] == [Status.FAIL]
    assert detail in index_findings[0].message
    assert ("FR-CASH-ROLLFORWARD", Status.NOT_RUN, None) in codes(review)


def test_a_missing_column_fails_and_the_identities_that_need_it_are_not_run(sample_config, forecast):
    review = review_forecast(forecast.drop(columns=["opex"]), sample_config)
    assert ("FR-MISSING-COLUMN", Status.FAIL, None) in codes(review)
    assert ("FR-IDENTITY-EBITDA", Status.NOT_RUN, None) in codes(review)
    assert not any(code == "FR-IDENTITY-GROSS-PROFIT" for code, _, _ in codes(review))


def test_a_non_finite_value_fails_for_its_column_and_month(sample_config, forecast):
    changed = forecast.copy()
    changed.loc[changed.index[7], "tax"] = math.nan
    review = review_forecast(changed, sample_config)
    assert ("FR-NON-FINITE", Status.FAIL, "2026-08") in codes(review)
    assert all(status is Status.FAIL for code, status, _ in codes(review) if code == "FR-NON-FINITE")
    # The identity that needs tax is reported as not run, not silently skipped.
    assert ("FR-IDENTITY-NET-INCOME", Status.NOT_RUN, "2026-08") in codes(review)


def test_a_value_that_is_not_a_number_is_reported_not_raised(sample_config, forecast):
    changed = forecast.astype(object)
    changed.loc[changed.index[7], "tax"] = "bad"
    review = review_forecast(changed, sample_config)
    assert ("FR-NON-FINITE", Status.FAIL, "2026-08") in codes(review)
    assert ("FR-IDENTITY-NET-INCOME", Status.NOT_RUN, "2026-08") in codes(review)


def test_an_integer_too_large_for_a_float_is_reported_not_raised(sample_config, forecast):
    changed = forecast.astype(object)
    changed.loc[changed.index[7], "tax"] = 10**400
    review = review_forecast(changed, sample_config)
    assert ("FR-NON-FINITE", Status.FAIL, "2026-08") in codes(review)
    assert ("FR-IDENTITY-NET-INCOME", Status.NOT_RUN, "2026-08") in codes(review)


def test_arithmetic_that_overflows_is_not_run_rather_than_failed(sample_config, forecast):
    changed = forecast.copy()
    # pretax_income = ebitda - da - interest holds in exact arithmetic, but
    # 1e308 - (-1e308) overflows a float before interest is taken off.
    changed.loc[changed.index[2], ["ebitda", "da", "interest", "pretax_income"]] = [1e308, -1e308, 1e308, 1e308]
    # The cash roll-forward: March opens at 1e308 and its change adds 1e308 more.
    changed.loc[changed.index[1:3], "ending_cash"] = 1e308
    changed.loc[changed.index[2], "change_in_cash"] = 1e308
    review = review_forecast(changed, sample_config)
    assert ("FR-IDENTITY-PRETAX-INCOME", Status.NOT_RUN, "2026-03") in codes(review)
    assert ("FR-IDENTITY-PRETAX-INCOME", Status.FAIL, "2026-03") not in codes(review)
    assert ("FR-CASH-ROLLFORWARD", Status.NOT_RUN, "2026-03") in codes(review)


def test_integer_arithmetic_is_exact_rather_than_wrapping(sample_config, forecast):
    changed = forecast.astype(object)
    big = np.int64(6_000_000_000_000_000_000)
    changed.loc[changed.index[4], ["net_income", "da", "wc_cash_impact"]] = [big, big, np.int64(0)]
    # 12e18 wrapped at 64 bits: 12,000,000,000,000,000,000 - 2**64.
    changed.loc[changed.index[4], "operating_cash_flow"] = np.int64(-6_446_744_073_709_551_616)
    review = review_forecast(changed, sample_config)
    assert ("FR-IDENTITY-OPERATING-CASH-FLOW", Status.FAIL, "2026-05") in codes(review)


@pytest.mark.parametrize("column", ["ending_cash", "revenue"])
def test_a_duplicate_column_fails_and_the_checks_that_read_it_are_not_run(sample_config, forecast, column):
    # Two identical copies: nothing else is wrong, so only the duplicate can fail.
    changed = pd.concat([forecast, forecast[[column]]], axis=1)
    review = review_forecast(changed, sample_config)
    assert review.failed
    assert ("FR-DUPLICATE-COLUMN", Status.FAIL, None) in codes(review)
    blocked = "FR-CASH-ROLLFORWARD" if column == "ending_cash" else "FR-IDENTITY-GROSS-PROFIT"
    assert (blocked, Status.NOT_RUN, None) in codes(review)


def test_a_non_finite_closing_cash_leaves_its_month_and_the_next_not_run(sample_config, forecast):
    changed = forecast.copy()
    changed.loc[changed.index[4], "ending_cash"] = math.nan
    review = review_forecast(changed, sample_config)
    # May cannot be checked, nor June, whose opening cash is May's closing cash;
    # July onwards is checked again.
    assert [(status, period) for code, status, period in codes(review) if code == "FR-CASH-ROLLFORWARD"] == [
        (Status.NOT_RUN, "2026-05"), (Status.NOT_RUN, "2026-06"),
    ]


@pytest.mark.parametrize("interest", [0, 0.0], ids=["integer", "float"])
def test_integer_arithmetic_beyond_the_float_range_is_not_run(sample_config, forecast, interest):
    changed = forecast.astype(object)
    # Each operand is a finite float, but their exact integer result is not.
    big = int(1e308)
    changed.loc[changed.index[2], ["ebitda", "da", "interest", "pretax_income"]] = [big, -big, interest, big]
    review = review_forecast(changed, sample_config)
    assert ("FR-IDENTITY-PRETAX-INCOME", Status.NOT_RUN, "2026-03") in codes(review)  # nosec B101: pytest outcome assertion
    assert ("FR-IDENTITY-PRETAX-INCOME", Status.FAIL, "2026-03") not in codes(review)  # nosec B101: pytest outcome assertion


def test_long_clean_float_forecast_and_integer_dtype_fallback(sample_config, forecast):
    cfg = sample_config.model_copy(update={"horizon_months": 120})
    tiled = pd.concat([forecast] * 10, ignore_index=True)
    tiled.index = pd.period_range(cfg.start_month, periods=120, freq="M")
    tiled["ending_cash"] = cfg.opening_balances.cash + tiled["change_in_cash"].cumsum()
    assert review_forecast(tiled, cfg).findings == ()

    int_forecast = forecast.copy()
    int_forecast["revenue"] = np.zeros(len(forecast), dtype=np.int64)
    int_forecast["cogs"] = np.zeros(len(forecast), dtype=np.int64)
    int_forecast["gross_profit"] = np.zeros(len(forecast), dtype=np.int64)
    review = review_forecast(int_forecast, sample_config)
    assert ("FR-IDENTITY-EBITDA", Status.FAIL, "2026-01") in codes(review)


def test_fast_path_falls_back_on_isolated_identity_and_rollforward_overflow(sample_config, forecast):
    # Identity overflow: all earlier identities hold, but revenue - cogs overflows.
    id_overflow = forecast.copy()
    id_overflow.loc[id_overflow.index[0], ["revenue", "cogs", "gross_profit"]] = [1e308, -1e308, 0.0]
    review = review_forecast(id_overflow, sample_config)
    assert ("FR-IDENTITY-GROSS-PROFIT", Status.NOT_RUN, "2026-01") in codes(review)

    # Roll-forward overflow: all 7 identities hold, but previous ending_cash + change_in_cash overflows.
    rf_overflow = forecast.copy()
    rf_overflow["change_in_cash"] = 0.0
    rf_overflow["ending_cash"] = 0.0
    rf_overflow.loc[rf_overflow.index[0], "change_in_cash"] = 1e308
    rf_overflow.loc[rf_overflow.index[0], "ending_cash"] = 1e308
    rf_overflow.loc[rf_overflow.index[1], "change_in_cash"] = 1e308
    rf_overflow.loc[rf_overflow.index[1], "ending_cash"] = 1e308
    # Keep change_in_cash consistent with identities (all 0 except principal = -1e308).
    for col in ("revenue", "cogs", "gross_profit", "opex", "ebitda", "da", "interest",
                "pretax_income", "tax", "net_income", "wc_cash_impact", "operating_cash_flow",
                "capex", "free_cash_flow", "principal"):
        rf_overflow[col] = 0.0
    rf_overflow.loc[rf_overflow.index[:2], "principal"] = -1e308
    cfg = sample_config.model_copy(update={
        "opening_balances": sample_config.opening_balances.model_copy(update={"cash": 0.0}),
    })
    review_rf = review_forecast(rf_overflow, cfg)
    assert ("FR-CASH-ROLLFORWARD", Status.NOT_RUN, "2026-02") in codes(review_rf)
