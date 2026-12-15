# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

import pandas as pd
import pytest

from pyfpa.au import fy_summary
from pyfpa.au.calendar import (
    format_au_date,
    fy_half_label,
    fy_label,
    fy_month_range,
    fy_quarter_label,
    fy_year,
)


def test_fy_year_boundary():
    assert fy_year("2026-06") == 2026
    assert fy_year("2026-07") == 2027
    assert fy_year(pd.Period("2025-12", freq="M")) == 2026


def test_fy_label():
    assert fy_label("2026-07") == "FY2027"
    assert fy_label("2027-06") == "FY2027"


def test_fy_quarter_labels_track_july_start():
    assert fy_quarter_label("2026-07") == "Q1 FY2027"
    assert fy_quarter_label("2026-09") == "Q1 FY2027"
    assert fy_quarter_label("2026-10") == "Q2 FY2027"
    assert fy_quarter_label("2027-01") == "Q3 FY2027"
    assert fy_quarter_label("2027-04") == "Q4 FY2027"
    assert fy_quarter_label("2027-06") == "Q4 FY2027"


def test_fy_half_labels():
    assert fy_half_label("2026-07") == "1H FY2027"
    assert fy_half_label("2026-12") == "1H FY2027"
    assert fy_half_label("2027-01") == "2H FY2027"
    assert fy_half_label("2027-06") == "2H FY2027"


def test_fy_month_range_covers_july_to_june():
    months = fy_month_range(2027)
    assert len(months) == 12
    assert str(months[0]) == "2026-07"
    assert str(months[-1]) == "2027-06"


def test_format_au_date_dd_mm_yyyy():
    assert format_au_date("2026-07-01") == "01/07/2026"


def test_fy_summary_groups_quarters_in_calendar_order():
    months = fy_month_range(2027)
    frame = pd.DataFrame({"revenue": [100.0] * 12}, index=months)
    quarters = fy_summary(frame, by="quarter")
    assert list(quarters.index) == [
        "Q1 FY2027",
        "Q2 FY2027",
        "Q3 FY2027",
        "Q4 FY2027",
    ]
    assert quarters["revenue"].tolist() == [300.0, 300.0, 300.0, 300.0]


@pytest.mark.parametrize("by,width", [("fy", 12), ("half", 6), ("quarter", 3)])
def test_complete_periods_require_every_month_once(by, width):
    months = pd.period_range("2026-07", periods=2 * width + 1, freq="M")
    frame = pd.DataFrame({"flow": 1}, index=months)
    complete = frame.iloc[:width]
    pd.testing.assert_frame_equal(
        fy_summary(complete.iloc[::-1], by, require_complete=True), fy_summary(complete, by)
    )
    for rows in (frame.iloc[:0], complete.iloc[1:], frame.iloc[1:width + 1],
                 frame.drop(months[1]), complete.iloc[[0] * width]):
        with pytest.raises(ValueError, match="complete"):
            fy_summary(rows, by, require_complete=True)


def test_fy_summary_rejects_unknown_grouping():
    months = fy_month_range(2027)
    frame = pd.DataFrame({"x": [1.0] * 12}, index=months)
    with pytest.raises(ValueError, match="by must be"):
        fy_summary(frame, by="week")


def test_fiscal_totals_keep_small_amounts_nulls_and_repeated_line_names():
    frame = pd.DataFrame(
        [[2**47, 2**53, None], [0.01, 1, 2.0], [-(2**47), -(2**53), None]],
        columns=["flow", "flow", "other"], index=pd.period_range("2026-07", periods=3, freq="M"),
    )
    for by in ("fy", "half", "quarter"):
        result = fy_summary(frame, by=by)
        assert result.columns.tolist() == ["flow", "flow", "other"]
        assert result.iloc[0].tolist() == [0.01, 1, 2.0]


def test_fy_labels_cannot_select_a_column_in_place_of_a_period():
    frame = pd.DataFrame({"FY2027": [3.0]}, index=pd.period_range("2026-07", periods=1, freq="M"))
    result = fy_summary(frame)
    assert result.index.name == "fy"
    assert result.loc["FY2027", "FY2027"] == 3.0


def test_fiscal_totals_preserve_mixed_column_order():
    frame = pd.DataFrame({"a": [1.0, 2.0], "note": ["A", "B"], "b": [1, 2]}, index=fy_month_range(2027)[:2])
    result = fy_summary(frame)
    assert result.columns.equals(frame.columns)
    assert result.loc["FY2027"].tolist() == [3.0, "AB", 3]


def test_fiscal_totals_reject_overflow_when_returning_to_float32():
    frame = pd.DataFrame({"x": pd.array([3e38, 3e38], dtype="float32")}, index=fy_month_range(2027)[:2])
    with pytest.warns(RuntimeWarning, match="overflow"), pytest.raises(ValueError, match="finite"):
        fy_summary(frame)


@pytest.mark.parametrize("dtype", ["float32", "Float32", "Float64"])
def test_fiscal_totals_keep_the_floating_column_type(dtype):
    frame = pd.DataFrame({"x": pd.array([1.25, None], dtype=dtype)}, index=fy_month_range(2027)[:2])
    result = fy_summary(frame)
    assert result.dtypes.equals(frame.dtypes)
    assert result.loc["FY2027", "x"] == 1.25


def test_integer_totals_widen_without_rounding_or_wrapping():
    frame = pd.DataFrame({"x": [2**63 - 1, 2]}, index=fy_month_range(2027)[:2])
    assert int(fy_summary(frame).loc["FY2027", "x"]) == 2**63 + 1
    frame.loc[pd.Period("2027-07", freq="M")] = [-1]
    assert fy_summary(frame)["x"].tolist() == [2**63 + 1, -1]


@pytest.mark.parametrize("amounts", [[2**64 - 1, 1], [-(2**63), -1], [1e308, 1e308], [float("inf"), 0.0]])
def test_fiscal_totals_refuse_wrapped_or_nonfinite_results(amounts):
    frame = pd.DataFrame({"flow": amounts}, index=pd.period_range("2026-07", periods=2, freq="M"))
    with pytest.raises(ValueError, match="out of range|finite"):
        fy_summary(frame)


@pytest.mark.parametrize("helper", [fy_year, fy_label, fy_quarter_label, fy_half_label])
@pytest.mark.parametrize("text", ["1/10/2026", "2026"])
def test_fy_helpers_refuse_text_that_is_not_iso(helper, text):
    # pandas reads "1/10/2026" as 10 January, in FY2026, and "2026" as January 2026.
    with pytest.raises(ValueError, match="ISO date"):
        helper(text)


def test_fy_helpers_read_an_iso_date_as_its_month():
    assert fy_year("2026-10-01") == 2027
    assert fy_quarter_label("2026-10-01") == "Q2 FY2027"
    assert fy_half_label(pd.Timestamp(2026, 10, 1)) == "1H FY2027"


def test_a_daily_period_is_read_as_its_month():
    assert fy_label(pd.Period("2026-07-15", freq="D")) == "FY2027"  # nosec B101: pytest outcome assertion
    assert fy_quarter_label(pd.Period("2026-06-30", freq="D")) == "Q4 FY2026"  # nosec B101: pytest outcome assertion
