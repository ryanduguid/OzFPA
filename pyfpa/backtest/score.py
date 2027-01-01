from __future__ import annotations

import math
from collections.abc import Callable, Mapping, Sequence
from typing import Literal

import pandas as pd
from pydantic import BaseModel, ConfigDict, FiniteFloat

from pyfpa.analysis.reconcile import line_variance

DEFAULT_SCORE_LINES = ("ending_cash", "ebitda", "revenue", "gross_margin")  # a tuple: it is a default argument
DEFAULT_WEIGHTS = {"ending_cash": 0.4, "ebitda": 0.3, "revenue": 0.2, "gross_margin": 0.1}


def _forecast_value(forecast_df: pd.DataFrame, column: str) -> float:
    if column not in forecast_df.columns:
        raise ValueError(f"forecast is missing {column!r}")
    values = forecast_df[column]
    if values.empty:
        raise ValueError("at least one forecast period is required")
    if column == "ending_cash":
        values = values.iloc[-1:]
    try:
        finite = not values.isna().any() and all(math.isfinite(value) for value in values)
    except (TypeError, ValueError, OverflowError):
        finite = False
    if not finite:
        raise ValueError(f"forecast {column!r} must contain finite numeric values")
    if column == "ending_cash":
        return float(values.iloc[-1])
    # Sum as Python integers to avoid fixed-width wrap, or in double precision for floats.
    integer = pd.api.types.is_integer_dtype(values) or all(isinstance(value, int) for value in values)
    return float(values.astype(object if integer else float).sum())


def _aggregate(
    lines: Sequence[str], source: Literal["forecast", "actual"], read: Callable[[str], float]
) -> dict[str, float]:
    out: dict[str, float] = {}
    for line in lines:
        try:
            if line == "gross_margin":
                revenue, gp = read("revenue"), read("gross_profit")
                if not math.isfinite(revenue) or not math.isfinite(gp):
                    raise ValueError(f"{source} gross_margin must have finite totals")
                value = gp / revenue if revenue else 0.0
            else:
                value = read(line)
        except (TypeError, OverflowError) as error:
            raise ValueError(f"{source} {line!r} must have a finite aggregate") from error
        if not math.isfinite(value):
            raise ValueError(f"{source} {line!r} must have a finite aggregate")
        out[line] = value
    return out


def extract_lines(forecast_df: pd.DataFrame, score_lines: Sequence[str]) -> dict[str, float]:
    """Reduce a monthly forecast to a {line: value} dict for scoring.

    `ending_cash` is a stock (take the last month); `gross_margin` is a ratio
    (Σ gross_profit / Σ revenue); every other line is a flow (sum).
    Selected evidence and aggregates must be finite. Stocks require only the
    final period. Fully observed zero revenue retains the zero-margin convention.
    """
    return _aggregate(score_lines, "forecast", lambda line: _forecast_value(forecast_df, line))


def aggregate_periods(
    period_dicts: Sequence[Mapping[str, float]], score_lines: Sequence[str]
) -> dict[str, float]:
    """Aggregate a chronological list of per-period actual dicts the same way
    `extract_lines` aggregates a forecast (flow=sum, stock=last, ratio=ΣGP/Σrev).

    Every flow and ratio input must be present and finite in every period;
    stocks require the final period's value. Missing evidence is never zero.
    Required totals and returned aggregates must also be finite.
    """
    if not period_dicts:
        raise ValueError("at least one actual period is required")
    required = set(score_lines) - {"ending_cash", "gross_margin"}
    if "gross_margin" in score_lines:
        required.update(("revenue", "gross_profit"))
    for index, period in enumerate(period_dicts, 1):
        if index == len(period_dicts) and "ending_cash" in score_lines:
            required.add("ending_cash")
        for field in required:
            if field not in period:
                raise ValueError(f"actual period {index} is missing {field!r}")
            if not math.isfinite(period[field]):
                raise ValueError(f"actual period {index} {field!r} must be finite")

    def actual(line: str) -> float:
        if line == "ending_cash":
            return float(period_dicts[-1][line])
        return sum(float(period[line]) for period in period_dicts)

    return _aggregate(score_lines, "actual", actual)


class ScoreResult(BaseModel):
    model_config = ConfigDict(revalidate_instances="always")

    fitness: FiniteFloat                       # weighted MAPE across scored lines; lower is better
    per_line: dict[str, FiniteFloat]           # signed error, (predicted - actual) / |actual|
    weights: dict[str, FiniteFloat]            # the (renormalized) weights actually used
    # The sign of each scored actual. per_line divides by |actual|, so the error
    # alone cannot always recover a negative actual. None on scores written
    # before this was recorded; see pyfpa.portfolio.recover.recover_actuals.
    actual_signs: dict[str, Literal[-1, 1]] | None = None


def score_forecast(
    predicted: Mapping[str, float],
    actual: Mapping[str, float],
    *,
    weights: Mapping[str, float] | None = None,
) -> ScoreResult:
    """Weighted MAPE requiring complete, finite evidence for every weighted line.

    Relative error is undefined for a zero actual; callers must choose an
    explicit alternative objective instead of silently omitting that line.
    Active relative errors and returned fitness must be finite.
    Every positive input weight must retain a positive normalised coefficient.
    """
    requested = DEFAULT_WEIGHTS if weights is None else weights
    if any(not math.isfinite(weight) or weight < 0 for weight in requested.values()):
        raise ValueError("scoring weights must be finite and non-negative")
    # Zero weights disable the line and its evidence requirements.
    lines = {line: weight for line, weight in requested.items() if weight > 0}
    if not lines:
        raise ValueError("scoring weights must sum to a positive value")
    unscorable = [line for line in lines if line not in predicted or line not in actual
                  or actual[line] == 0 or not math.isfinite(actual[line])
                  or not math.isfinite(predicted[line])]
    if unscorable:
        raise ValueError(f"no scorable lines for requested evidence: {unscorable}")
    per_line: dict[str, float] = {}
    for line in lines:
        error = line_variance(line, predicted[line], actual[line]).variance_pct
        if not math.isfinite(error):
            raise ValueError(f"scoring error for {line!r} must be finite")
        per_line[line] = error
    total_w = sum(lines.values())
    if not math.isfinite(total_w):
        raise ValueError("scoring weights must sum to a finite number")
    used = {line: weight / total_w for line, weight in lines.items()}
    for line, weight in used.items():
        if weight <= 0.0:  # normalised weights are never negative; this catches underflow
            raise ValueError(
                f"positive scoring weight for {line!r} rounds to zero during normalisation"
            )
    fitness = sum(used[line] * abs(per_line[line]) for line in lines)
    if not math.isfinite(fitness):
        raise ValueError("scoring fitness must be finite")
    signs: dict[str, Literal[-1, 1]] = {line: 1 if actual[line] > 0 else -1 for line in lines}
    return ScoreResult(fitness=fitness, per_line=per_line, weights=used, actual_signs=signs)
