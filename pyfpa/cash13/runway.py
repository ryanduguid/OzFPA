from __future__ import annotations

import math
from typing import Any

import numpy as np
import pandas as pd


def _first_week(weeks: pd.Index) -> int | None:
    return None if weeks.empty else int(weeks[0])


def _require_non_negative(value: float, name: str) -> None:
    if isinstance(value, bool) or not 0 <= value < float("inf"):
        raise ValueError(f"{name} must be finite and not negative, got {value}")


def _cent_floor(value: float) -> float:
    # The series round half to even on x * 100, so round thresholds the same way, not with round().
    scaled = value * 100
    return float(np.rint(scaled)) / 100 if math.isfinite(scaled) else value


def runway_summary(
    forecast_df: pd.DataFrame,
    headroom_buffer: float = 0.0,
    *,
    min_liquidity: float | None = None,
) -> dict[str, Any]:
    """Summarise a 13-week forecast: cash trough and the weeks below zero.

    Returns {"min_cash": float, "min_week": int, "first_negative_week": int | None,
    "negative_weeks": list[int]}, where "negative_weeks" names every week whose
    ending cash is below zero, in order. A forecast with a headroom column adds
    "min_headroom", "first_headroom_breach_week" and "headroom_breach_weeks", the
    first and every week headroom is below `headroom_buffer`. When `min_liquidity`
    is supplied, adds "first_min_liquidity_breach_week" and
    "min_liquidity_breach_weeks" against headroom (when present) or ending cash.
    All comparisons are made to the cent, so float drift in cent-exact flows (a
    closing balance of -1.1e-13) is not a breach.
    """
    _require_non_negative(headroom_buffer, "headroom_buffer")
    if min_liquidity is not None:
        _require_non_negative(min_liquidity, "min_liquidity")
    ending = forecast_df["ending_cash"]
    cents = ending.map(_cent_floor)
    negative = cents.index[cents < 0]
    summary: dict[str, Any] = {
        "min_cash": float(ending.min()),
        "min_week": int(ending.idxmin()),
        "first_negative_week": _first_week(negative),
        "negative_weeks": [int(week) for week in negative],
    }
    if "headroom" in forecast_df.columns:
        headroom = forecast_df["headroom"]
        breach = headroom.index[headroom.map(_cent_floor) < _cent_floor(headroom_buffer)]
        summary["min_headroom"] = float(headroom.min())
        summary["first_headroom_breach_week"] = _first_week(breach)
        summary["headroom_breach_weeks"] = [int(week) for week in breach]
    if min_liquidity is not None:
        liquidity = forecast_df["headroom"] if "headroom" in forecast_df.columns else ending
        covenant = liquidity.index[liquidity.map(_cent_floor) < _cent_floor(min_liquidity)]
        summary["first_min_liquidity_breach_week"] = _first_week(covenant)
        summary["min_liquidity_breach_weeks"] = [int(week) for week in covenant]
    return summary


def funding_gap(
    forecast_df: pd.DataFrame,
    *,
    min_cash: float = 0.0,
    min_liquidity: float | None = None,
) -> dict[str, Any]:
    """Solve the minimum peak additional funding needed to keep every week at or
    above `min_cash` (ending cash) and optional `min_liquidity` (headroom when
    present, else ending cash), measured to the cent.
    """
    _require_non_negative(min_cash, "min_cash")
    if min_liquidity is not None:
        _require_non_negative(min_liquidity, "min_liquidity")
    ending = forecast_df["ending_cash"]
    cash_short = _cent_floor(min_cash) - ending.round(2)
    cash_cents = max(0, int(np.rint(float(cash_short.max()) * 100)))
    cash_gap = cash_cents / 100
    cash_peak = int(cash_short.idxmax())
    cash_week = cash_peak if cash_cents > 0 else None

    liq_cents = 0
    liq_peak = cash_peak
    liquidity_week: int | None = None
    if min_liquidity is not None:
        liquidity = forecast_df["headroom"] if "headroom" in forecast_df.columns else ending
        liq_short = _cent_floor(min_liquidity) - liquidity.round(2)
        liq_cents = max(0, int(np.rint(float(liq_short.max()) * 100)))
        liq_peak = int(liq_short.idxmax())
        liquidity_week = liq_peak if liq_cents > 0 else None

    liquidity_gap = liq_cents / 100
    req_cents = max(cash_cents, liq_cents)
    if req_cents == 0:
        binding, peak_week = "none", None
    elif cash_cents == liq_cents:
        binding, peak_week = "both", min(cash_peak, liq_peak)
    elif cash_cents > liq_cents:
        binding, peak_week = "min_cash", cash_week
    else:
        binding, peak_week = "min_liquidity", liquidity_week

    return {
        "required_funding": req_cents / 100,
        "cash_gap": cash_gap,
        "cash_gap_week": cash_week,
        "liquidity_gap": liquidity_gap,
        "liquidity_gap_week": liquidity_week,
        "binding_constraint": binding,
        "peak_week": peak_week,
    }
