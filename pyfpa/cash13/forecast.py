from __future__ import annotations

import math
from datetime import date
from decimal import Context, Decimal, localcontext
from itertools import accumulate

import numpy as np
import pandas as pd

from pyfpa.cash13.flows import expand_flow
from pyfpa.cash13.runway import _cent_floor
from pyfpa.cash13.schemas import Cash13Config, WeeklyFlow


class _FacilityConflict(ValueError):
    """A scheduled draw or repayment exceeds the available balance."""


def _interest_policy(cfg: Cash13Config) -> bool:
    return bool(cfg.facility_rate) and (cfg.auto_draw or cfg.sweep_surplus)


def _sum_flows(
    flows: list[WeeklyFlow], weeks: int, window_start: date | None, *, exact: bool = False,
) -> list[float]:
    """Sum each flow's weekly amounts into a single length-`weeks` list."""
    rows = (expand_flow(flow, weeks, window_start) for flow in flows)
    # Split and single receipts must agree at a half-cent interest tie.
    if exact and len(flows) > 1:
        with localcontext(Context(prec=1000)):
            amounts = [Decimal(0)] * weeks
            for row in rows:
                for i, amount in enumerate(row):
                    if amount:
                        amounts[i] += Decimal(str(amount))
            return [float(total) for total in amounts]
    totals = [0.0] * weeks
    for row in rows:
        for i, amount in enumerate(row):
            totals[i] += amount
    return totals


def _interest_request(
    cfg: Cash13Config, principal: float, interest: float, cash: tuple[float, ...],
) -> float:
    """Return a positive draw or negative sweep before the facility caps."""
    # Compare at 52 times the weekly amount. Exactly half a cent rounds to zero.
    # Allow 309 integer digits and two factors of up to 324 fractional places.
    with localcontext(Context(prec=1000)):
        margin = sum(Decimal(str(x)) for x in cash) - Decimal(str(cfg.min_cash or 0.0))
        needed = Decimal(str(principal)) * Decimal(str(cfg.facility_rate)) - 52 * margin
        if needed > Decimal("0.26"):
            return interest if not margin else float(needed / 52)
        needed += 52 * Decimal(str(cfg.headroom_buffer))
        return float(needed / 52) if needed < Decimal("-0.26") else 0.0


def _apply_policy(
    balance: float,
    drawn: float,
    limit: float,
    cfg: Cash13Config,
    request: float | None = None,
) -> tuple[float, float, float, float]:
    """Apply opt-in auto-draw to `min_cash` and surplus sweep above buffer."""
    auto_draw = 0.0
    auto_repay = 0.0
    if not (math.isfinite(balance) and math.isfinite(drawn)):
        return balance, drawn, auto_draw, auto_repay
    if request is None:
        floor = cfg.min_cash or 0.0
        request = floor - balance if balance < floor else min(0.0, floor + cfg.headroom_buffer - balance)
        if np.rint(request * 100.0) == 0:
            request = 0.0
    if cfg.auto_draw and request > 0.0:
        available = max(0.0, limit - drawn)
        if np.rint(available * 100.0) > 0.0:
            auto_draw = min(request, available)
            balance += auto_draw
            drawn += auto_draw
    if cfg.sweep_surplus and request < 0.0 and np.rint(drawn * 100.0) > 0.0:
        auto_repay = min(-request, drawn)
        balance -= auto_repay
        drawn = max(0.0, drawn - auto_repay)
    return balance, drawn, auto_draw, auto_repay


def _debt_frame(
    cfg: Cash13Config,
    limit: float,
    receipts: list[float],
    disbursements: list[float],
) -> dict[str, list[float]]:
    weeks = cfg.weeks
    exact = _interest_policy(cfg)
    scheduled_draws = _sum_flows(cfg.facility_draws, weeks, cfg.window_start, exact=exact)
    scheduled_repayments = _sum_flows(cfg.facility_repayments, weeks, cfg.window_start, exact=exact)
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
    balance, drawn = cfg.opening_cash, cfg.opening_drawn
    for week, (receipt, payment, draw, repay) in enumerate(
        zip(receipts, disbursements, scheduled_draws, scheduled_repayments),
        start=1,
    ):
        interest = (drawn * cfg.facility_rate / 52.0) + 0.0 if cfg.facility_rate is not None else 0.0
        opening, principal = balance, drawn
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
        request = None
        if exact:
            request = _interest_request(cfg, principal, interest, (opening, receipt, -payment, draw, -repay))
        balance, drawn, auto_d, auto_r = _apply_policy(balance, drawn, limit, cfg, request)
        week_draw, week_repay = draw + auto_d, repay + auto_r
        net_cash = (receipt - payment - interest) + (week_draw - week_repay)
        if request is not None:
            balance = opening + net_cash
        available = limit - drawn
        cols["facility_draws"].append(week_draw)
        cols["facility_repayments"].append(week_repay)
        if "facility_interest" in cols:
            cols["facility_interest"].append(interest)
        if "auto_draws" in cols:
            cols["auto_draws"].append(auto_d)
            cols["auto_repayments"].append(auto_r)
        cols["net_cash"].append(net_cash)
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
    cfg: Cash13Config, receipts: list[float], disbursements: list[float],
) -> dict[str, list[float]]:
    has_debt = (
        cfg.opening_drawn > 0
        or bool(cfg.facility_draws)
        or bool(cfg.facility_repayments)
        or cfg.facility_rate is not None
        or cfg.auto_draw
        or cfg.sweep_surplus
    )
    limit = cfg.facility_limit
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
    exact = _interest_policy(cfg)
    receipts = _sum_flows(cfg.receipts, weeks, cfg.window_start, exact=exact)
    disbursements = _sum_flows(cfg.disbursements, weeks, cfg.window_start, exact=exact)
    idx = pd.RangeIndex(start=1, stop=weeks + 1, name="week")
    frame = pd.DataFrame(_cash_path(cfg, receipts, disbursements), index=idx)
    if cfg.min_liquidity is not None:
        liquidity = frame["headroom"] if "headroom" in frame.columns else frame["ending_cash"]
        frame["min_liquidity_breach"] = liquidity.map(_cent_floor) < _cent_floor(cfg.min_liquidity)
    return frame
