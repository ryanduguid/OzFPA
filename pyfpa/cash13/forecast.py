from __future__ import annotations

import math
from datetime import date
from fractions import Fraction
from itertools import accumulate
from typing import NamedTuple

import numpy as np
import pandas as pd

from pyfpa.cash13.flows import expand_flow
from pyfpa.cash13.runway import _cent_floor
from pyfpa.cash13.schemas import Cash13Config, WeeklyFlow


class _FacilityConflict(ValueError):
    """A scheduled draw or repayment exceeds the available balance."""


def _sum_flows(flows: list[WeeklyFlow], weeks: int, window_start: date | None) -> list[float]:
    """Sum each flow's weekly amounts into a single length-`weeks` list."""
    totals = [0.0] * weeks
    for flow in flows:
        for i, amount in enumerate(expand_flow(flow, weeks, window_start)):
            totals[i] += amount
    return totals


def _apply_policy(
    balance: float,
    drawn: float,
    limit: float,
    cfg: Cash13Config,
) -> tuple[float, float, float, float]:
    """Apply opt-in auto-draw to `min_cash` and surplus sweep above buffer."""
    auto_draw = 0.0
    auto_repay = 0.0
    if not (math.isfinite(balance) and math.isfinite(drawn)):
        return balance, drawn, auto_draw, auto_repay
    if cfg.auto_draw and cfg.min_cash is not None:
        deficit = cfg.min_cash - balance
        available = max(0.0, limit - drawn)
        if deficit > 0.0 and float(np.rint(deficit * 100.0)) > 0.0 and float(np.rint(available * 100.0)) > 0.0:
            auto_draw = min(deficit, available)
            balance += auto_draw
            drawn += auto_draw
    if cfg.sweep_surplus:
        keep = (cfg.min_cash or 0.0) + cfg.headroom_buffer
        surplus = balance - keep
        if surplus > 0.0 and float(np.rint(surplus * 100.0)) > 0.0 and float(np.rint(drawn * 100.0)) > 0.0:
            auto_repay = min(surplus, drawn)
            balance -= auto_repay
            drawn = max(0.0, drawn - auto_repay)
    return balance, drawn, auto_draw, auto_repay


def _debt_columns(
    cfg: Cash13Config, receipts: list[float], disbursements: list[float],
) -> dict[str, list[float]]:
    cols: dict[str, list[float]] = {
        "receipts": receipts,
        "disbursements": disbursements,
        "facility_draws": [],
        "facility_repayments": [],
    }
    if cfg.facility_rate is not None:
        cols["facility_interest"] = []
    if cfg.auto_draw or cfg.sweep_surplus:
        cols["auto_draws"] = []
        cols["auto_repayments"] = []
    for name in ("net_cash", "ending_cash", "drawn_balance", "available_facility", "headroom"):
        cols[name] = []
    return cols


def _reported(value: Fraction, column: str) -> float:
    try:
        return float(value)
    except OverflowError as error:
        raise ValueError(f"{column} contains non-finite values") from error


def _policy_totals(
    cfg: Cash13Config, flows: list[WeeklyFlow], replacements: list[float] | None = None,
) -> list[Fraction]:
    """Sum decimal postings before converting the reported amounts to floats."""
    if replacements is not None:
        return [Fraction(str(value)) for value in replacements]
    totals = [Fraction(0)] * cfg.weeks
    for flow in flows:
        for i, amount in enumerate(expand_flow(flow, cfg.weeks, cfg.window_start)):
            if amount:
                totals[i] += Fraction(str(amount))
    return totals


_HALF_CENT = Fraction(1, 200)


class _PolicyParams(NamedTuple):
    cap: Fraction
    floor: Fraction
    keep: Fraction
    rate: Fraction
    auto_draw: bool
    sweep_surplus: bool


class _WeekFlows(NamedTuple):
    receipt: Fraction
    payment: Fraction
    draw: Fraction
    repay: Fraction


def _clamp_drawn(drawn: Fraction, cap: Fraction, week: int) -> Fraction:
    if drawn < -_HALF_CENT:
        raise _FacilityConflict(f"facility repayments exceed drawn balance in week {week}")
    if drawn > cap + _HALF_CENT:
        raise _FacilityConflict(f"facility draws exceed facility_limit in week {week}")
    return min(cap, max(Fraction(0), drawn))


def _policy_move(
    cash: Fraction, drawn: Fraction, params: _PolicyParams,
) -> tuple[Fraction, Fraction]:
    # Clip first. A movement of exactly half a cent rounds to even (zero).
    auto_draw = min(params.floor - cash, params.cap - drawn)
    auto_repay = min(cash - params.keep, drawn)
    if not params.auto_draw or auto_draw <= _HALF_CENT:
        auto_draw = Fraction(0)
    if not params.sweep_surplus or auto_repay <= _HALF_CENT:
        auto_repay = Fraction(0)
    return auto_draw, auto_repay


def _policy_week(
    week: int,
    balances: tuple[Fraction, Fraction],
    flows: _WeekFlows,
    params: _PolicyParams,
    cols: dict[str, list[float]],
) -> tuple[Fraction, Fraction]:
    cash, drawn = balances
    charge = drawn * params.rate
    opening = cash
    cash += flows.receipt - flows.payment + flows.draw - flows.repay - charge
    drawn += flows.draw - flows.repay
    _reported(cash, "ending_cash")  # Check overflow before a conflict can mask it.
    drawn = _clamp_drawn(drawn, params.cap, week)
    auto_draw, auto_repay = _policy_move(cash, drawn, params)
    cash += auto_draw - auto_repay
    drawn += auto_draw - auto_repay

    drawn_now = float(auto_draw)
    cols["facility_draws"].append(
        _reported(flows.draw + auto_draw, "facility_draws") if flows.draw else drawn_now,
    )
    cols["facility_repayments"].append(
        _reported(flows.repay + auto_repay, "facility_repayments"),
    )
    if "facility_interest" in cols:
        cols["facility_interest"].append(float(charge))
    cols["auto_draws"].append(drawn_now)
    cols["auto_repayments"].append(float(auto_repay))
    cols["net_cash"].append(_reported(cash - opening, "net_cash"))
    cols["ending_cash"].append(_reported(cash, "ending_cash"))
    cols["drawn_balance"].append(float(drawn))
    cols["available_facility"].append(float(params.cap - drawn))
    cols["headroom"].append(_reported(cash + params.cap - drawn, "headroom"))
    return cash, drawn


def _policy_frame(
    cfg: Cash13Config, limit: float, receipts: list[float] | None, payments: list[float] | None,
) -> dict[str, list[float]]:
    # Weekly interest can repeat indefinitely in decimal. Keep it and both
    # balances as fractions until reporting, including after a capped draw.
    params = _PolicyParams(
        cap=Fraction(str(limit)),
        floor=Fraction(str(cfg.min_cash or 0)),
        keep=Fraction(str(cfg.min_cash or 0)) + Fraction(str(cfg.headroom_buffer)),
        rate=Fraction(str(cfg.facility_rate or 0)) / 52,
        auto_draw=cfg.auto_draw,
        sweep_surplus=cfg.sweep_surplus,
    )
    incoming = _policy_totals(cfg, cfg.receipts, receipts)
    outgoing = _policy_totals(cfg, cfg.disbursements, payments)
    cols = _debt_columns(cfg, [_reported(x, "receipts") for x in incoming],
                         [_reported(x, "disbursements") for x in outgoing])
    balances = (Fraction(str(cfg.opening_cash)), Fraction(str(cfg.opening_drawn)))
    for week, items in enumerate(
        zip(
            incoming,
            outgoing,
            _policy_totals(cfg, cfg.facility_draws),
            _policy_totals(cfg, cfg.facility_repayments),
            strict=True,
        ),
        start=1,
    ):
        balances = _policy_week(week, balances, _WeekFlows(*items), params, cols)
    return cols


def _debt_frame(
    cfg: Cash13Config,
    limit: float,
    receipts: list[float],
    disbursements: list[float],
) -> dict[str, list[float]]:
    weeks = cfg.weeks
    scheduled_draws = _sum_flows(cfg.facility_draws, weeks, cfg.window_start)
    scheduled_repayments = _sum_flows(cfg.facility_repayments, weeks, cfg.window_start)
    cols = _debt_columns(cfg, receipts, disbursements)
    balance, drawn = cfg.opening_cash, cfg.opening_drawn
    for week, (receipt, payment, draw, repay) in enumerate(
        zip(receipts, disbursements, scheduled_draws, scheduled_repayments),
        start=1,
    ):
        interest = (drawn * cfg.facility_rate / 52.0) + 0.0 if cfg.facility_rate is not None else 0.0
        balance += (receipt - payment - interest) + (draw - repay)
        drawn += draw - repay
        if not math.isfinite(balance):
            _require_finite(cols)
            raise ValueError("ending_cash contains non-finite values")
        if math.isfinite(drawn) and drawn < 0.0:
            if float(np.rint(drawn * 100.0)) < 0.0:
                _require_finite(cols)
                raise _FacilityConflict(f"facility repayments exceed drawn balance in week {week}")
            drawn = 0.0
        if math.isfinite(drawn) and drawn > limit:
            if float(np.rint((drawn - limit) * 100.0)) > 0.0:
                _require_finite(cols)
                raise _FacilityConflict(f"facility draws exceed facility_limit in week {week}")
            drawn = limit
        available = limit - drawn
        cols["facility_draws"].append(draw)
        cols["facility_repayments"].append(repay)
        if "facility_interest" in cols:
            cols["facility_interest"].append(interest)
        cols["net_cash"].append((receipt - payment - interest) + (draw - repay))
        cols["ending_cash"].append(balance)
        cols["drawn_balance"].append(drawn)
        cols["available_facility"].append(available)
        cols["headroom"].append(balance + available)
    return cols


def _require_finite(frame: pd.DataFrame | dict[str, list[float]]) -> None:
    """Check completed forecasts and partial paths before a conflict can hide an overflow."""
    for column, values in frame.items():
        if not all(math.isfinite(value) for value in values):
            raise ValueError(f"{column} contains non-finite values")


def _cash_path(
    cfg: Cash13Config, receipts: list[float] | None = None, disbursements: list[float] | None = None,
) -> dict[str, list[float]]:
    limit = cfg.facility_limit
    if limit is not None and (cfg.auto_draw or cfg.sweep_surplus):
        return _policy_frame(cfg, limit, receipts, disbursements)
    if receipts is None:
        receipts = _sum_flows(cfg.receipts, cfg.weeks, cfg.window_start)
    if disbursements is None:
        disbursements = _sum_flows(cfg.disbursements, cfg.weeks, cfg.window_start)
    has_debt = (
        cfg.opening_drawn > 0
        or bool(cfg.facility_draws)
        or bool(cfg.facility_repayments)
        or cfg.facility_rate is not None
    )
    if limit is not None and has_debt:
        cols = _debt_frame(cfg, limit, receipts, disbursements)
    else:
        net_cash = [r - d for r, d in zip(receipts, disbursements)]
        ending_cash = list(accumulate(net_cash, initial=cfg.opening_cash))[1:]
        cols = {
            "receipts": receipts,
            "disbursements": disbursements,
            "net_cash": net_cash,
            "ending_cash": ending_cash,
        }
        if limit is not None:
            cols["headroom"] = [cash + limit for cash in ending_cash]
    _require_finite(cols)
    return cols


def cash13_forecast(cfg: Cash13Config) -> pd.DataFrame:
    """Weekly direct-method cash forecast: receipts, disbursements, net, and
    cumulative ending cash, plus headroom when the config states a facility
    limit. When opening_drawn, facility_draws, facility_repayments,
    facility_rate, auto_draw or sweep_surplus are supplied, tracks drawn debt
    and unused credit separately so cash plus unused credit stays reconciled
    (deducting weekly interest when facility_rate is set). When min_liquidity
    is supplied, adds weekly boolean `min_liquidity_breach` flags."""
    weeks = cfg.weeks
    idx = pd.RangeIndex(start=1, stop=weeks + 1, name="week")
    frame = pd.DataFrame(_cash_path(cfg), index=idx)
    if cfg.min_liquidity is not None:
        liquidity = frame["headroom"] if "headroom" in frame.columns else frame["ending_cash"]
        frame["min_liquidity_breach"] = liquidity.map(_cent_floor) < _cent_floor(cfg.min_liquidity)
    return frame
