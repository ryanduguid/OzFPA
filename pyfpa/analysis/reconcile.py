from __future__ import annotations

import math
from collections.abc import Mapping
from typing import NamedTuple

import pandas as pd


class LineVariance(NamedTuple):
    model: float
    actual: float
    variance: float
    variance_pct: float


def line_variance(line: str, model: float, actual: float) -> LineVariance:
    """Compare one line without constructing a reconciliation report."""
    try:
        m, a = float(model), float(actual)
    except (TypeError, ValueError, OverflowError) as error:
        raise ValueError(f"reconciliation {line!r} operands must be finite") from error
    if not math.isfinite(m) or not math.isfinite(a):
        raise ValueError(f"reconciliation {line!r} operands must be finite")
    variance = m - a
    if not math.isfinite(variance):
        raise ValueError(f"reconciliation {line!r} variance must be finite")
    percent = variance / abs(a) if a else (0.0 if m == 0 else math.nan)
    if a and not math.isfinite(percent):
        raise ValueError(f"reconciliation {line!r} percentage must be finite")
    return LineVariance(m, a, variance, percent)


type _Row = tuple[float, float, float, float, bool]


def comparison_rows(
    model: Mapping[str, float], actual: Mapping[str, float], tolerance: float,
) -> tuple[list[str], list[_Row]]:
    """Return labels and row values in actual order, before building a report."""
    lines = list(actual)
    if difference := set(model).symmetric_difference(lines):
        raise ValueError(f"reconciliation line sets differ: {sorted(difference)}")
    rows = []
    for line in lines:
        row = line_variance(line, model[line], actual[line])
        within = abs(row.variance_pct) <= tolerance if row.actual else row.model == 0
        rows.append((*row, within))
    return lines, rows


def reconcile(
    model: Mapping[str, float],
    actual: Mapping[str, float],
    *,
    tolerance: float = 0.01,
) -> pd.DataFrame:
    """Compare modelled versus actual line items.

    ``variance = model - actual``, ``variance_pct = variance / |actual|``
    (undefined when actual is 0), so its sign is the variance's: positive when
    the model is above the actual, also on a negative line such as a loss. A
    line is within tolerance when
    ``|variance_pct| <= tolerance``, or when both values are 0. Both are
    proportions, not percentages or dollars: 0.01 is 1 per cent of the actual.
    Operands, absolute variance and defined percentages must be finite;
    unsupported arithmetic raises ValueError identifying the line.

    Returns a frame indexed by line, in ``actual``'s order, with columns
    ``model, actual, variance, variance_pct, within_tolerance``.
    """
    lines, rows = comparison_rows(model, actual, tolerance)
    return pd.DataFrame(
        rows, index=pd.Index(lines, name="line"), columns=[*LineVariance._fields, "within_tolerance"]
    )
