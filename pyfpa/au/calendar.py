# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Australian fiscal calendar helpers.

Australian financial years run 1 July to 30 June and are labelled by the
ending year: FY2027 covers July 2026 to June 2027. Quarters follow the
fiscal year (Q1 FY2027 = Jul-Sep 2026); halves are 1H (Jul-Dec) and
2H (Jan-Jun). Dates render dd/mm/yyyy.

All helpers accept a ``pandas.Period`` (freq M) or a ``YYYY-MM`` or
``YYYY-MM-DD`` string, matching the kernel's monthly convention in
``pyfpa.models.periods``.
"""

from __future__ import annotations

import math
import re

import pandas as pd

from pyfpa._totals import finite_sum

# The format EntityConfig documents for months, optionally with a day. pandas
# reads "1/10/2026" month first, as January, so Australian day-first text is
# refused rather than silently read as a different date.
ISO_MONTH_OR_DATE = re.compile(r"\d{4}-\d{2}(-\d{2})?")


def require_iso(text: str, what: str) -> str:
    """Return ``text`` when it is YYYY-MM or YYYY-MM-DD; refuse any other form."""
    if not ISO_MONTH_OR_DATE.fullmatch(text.strip()):
        raise ValueError(f"{what} must be an ISO date, YYYY-MM or YYYY-MM-DD, got {text!r}")
    return text.strip()


def _as_period(period: str | pd.Period) -> pd.Period:
    if isinstance(period, pd.Period):
        if period.freq != pd.tseries.offsets.MonthEnd():
            return period.asfreq("M")
        return period
    if isinstance(period, str):
        period = require_iso(period, "period")
    return pd.Period(period, freq="M")


def fy_year(period: str | pd.Period) -> int:
    """Financial year (labelled by ending year) containing `period`.

    July 2026 -> 2027; June 2026 -> 2026.
    """
    p = _as_period(period)
    return int(p.year) + 1 if p.month >= 7 else int(p.year)


def fy_label(period: str | pd.Period) -> str:
    """'FY2027' for any month in July 2026 - June 2027."""
    return f"FY{fy_year(period)}"


def fy_quarter_label(period: str | pd.Period) -> str:
    """'Q1 FY2027' for Jul-Sep 2026, through 'Q4 FY2027' for Apr-Jun 2027."""
    p = _as_period(period)
    quarter = ((p.month - 7) % 12) // 3 + 1
    return f"Q{quarter} {fy_label(p)}"


def fy_half_label(period: str | pd.Period) -> str:
    """'1H FY2027' for Jul-Dec 2026, '2H FY2027' for Jan-Jun 2027."""
    p = _as_period(period)
    half = 1 if p.month >= 7 else 2
    return f"{half}H {fy_label(p)}"


def fy_month_range(fy: int) -> pd.PeriodIndex:
    """Monthly PeriodIndex for the financial year ending 30 June `fy`.

    fy_month_range(2027) -> 2026-07 .. 2027-06.
    """
    return pd.period_range(start=pd.Period(f"{fy - 1}-07", freq="M"), periods=12, freq="M")


def format_au_date(value: pd.Timestamp | str) -> str:
    """Render a date as dd/mm/yyyy. Text input must be ISO."""
    if isinstance(value, str):
        value = require_iso(value, "date")
    return str(pd.Timestamp(value).strftime("%d/%m/%Y"))


def fy_summary(frame: pd.DataFrame, by: str = "fy", *, require_complete: bool = False) -> pd.DataFrame:
    """Sum a monthly frame (PeriodIndex rows) into FY, FY-quarter or FY-half rows.

    `by` is one of 'fy', 'quarter', 'half'. Row order follows the calendar.
    Supply flow columns. Missing amounts contribute zero. Floating totals
    retain small postings across cancelling balances. Integer totals must
    fit a signed or unsigned 64-bit value. Labels group the supplied months
    only. Set require_complete to refuse partial periods or gaps.
    """
    # groupby(sort=False) below orders groups by first appearance, so sort the
    # periods first. Sorting the labels instead would not work: "FY2027 Q1"
    # sorts before "FY2026 Q3" alphabetically.
    frame = frame.sort_index()
    if by == "fy":
        keys = [fy_label(p) for p in frame.index]
    elif by == "quarter":
        keys = [fy_quarter_label(p) for p in frame.index]
    elif by == "half":
        keys = [fy_half_label(p) for p in frame.index]
    else:
        raise ValueError(f"by must be 'fy', 'quarter' or 'half', got {by!r}")
    if require_complete:
        width = {"fy": 12, "half": 6, "quarter": 3}[by]
        index = frame.index
        if (
            not isinstance(index, pd.PeriodIndex)
            or index.freqstr != "M"
            or not keys
            or len(keys) != width * len(set(keys))
            or not index.equals(pd.period_range(index[0], periods=len(index), freq="M"))
        ):
            raise ValueError(f"expected complete {by} periods of {width} months")
    # Group by the supplied labels even if one is also a column name. Work by
    # position so repeated names stay distinct. Sum floats once with fsum.
    groups = frame.set_axis(range(frame.shape[1]), axis=1).groupby(pd.Index(keys, name=by), sort=False)
    grouped = groups[[i for i, dtype in enumerate(frame.dtypes) if dtype.kind != "f"]].sum()
    for pos, dtype in enumerate(frame.dtypes):
        if dtype.kind not in "fiu":
            continue
        values = frame.iloc[:, pos].fillna(0).tolist()
        if dtype.kind == "f":
            totals = [
                finite_sum((values[i] for i in groups.indices[key]), f"{key} {frame.columns[pos]} total")
                for key in grouped.index
            ]
            typed = pd.array(totals, dtype=dtype)
            if not all(math.isfinite(value) for value in typed):
                raise ValueError(f"{frame.columns[pos]} total must be finite")
            grouped.insert(pos, pos, typed)
        else:
            whole = [sum(int(values[i]) for i in groups.indices[key]) for key in grouped.index]
            if whole != grouped[pos].tolist():
                if min(whole) < -(2**63) or max(whole) >= 2**64:
                    raise ValueError(f"{frame.columns[pos]} integer total out of range")
                # A negative total and a total above int64 cannot share one fixed-width dtype.
                grouped[pos] = pd.array(whole, dtype=object if min(whole) < 0 else "uint64")
    grouped.columns = frame.columns
    return grouped
