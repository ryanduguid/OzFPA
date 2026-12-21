from __future__ import annotations

import math
from datetime import date
from itertools import accumulate

import numpy as np
import pandas as pd

from pyfpa.cash13.flows import expand_flow
from pyfpa.cash13.schemas import Cash13Config, WeeklyFlow


def _sum_flows(flows: list[WeeklyFlow], weeks: int, window_start: date | None) -> list[float]:
    """Sum each flow's weekly amounts into a single length-`weeks` list."""
    totals = [0.0] * weeks
    for flow in flows:
        for i, amount in enumerate(expand_flow(flow, weeks, window_start)):
            totals[i] += amount
    return totals


def _debt_frame(
    cfg: Cash13Config,
    limit: float,
    receipts: list[float],
    disbursements: list[float],
) -> dict[str, list[float]]:
    weeks = cfg.weeks
    draws = _sum_flows(cfg.facility_draws, weeks, cfg.window_start)
    repayments = _sum_flows(cfg.facility_repayments, weeks, cfg.window_start)
    net_cash: list[float] = []
    ending_cash: list[float] = []
    drawn_balance: list[float] = []
    available_facility: list[float] = []
    headroom: list[float] = []
    balance = cfg.opening_cash
    drawn = cfg.opening_drawn
    for week, (receipt, payment, draw, repay) in enumerate(
        zip(receipts, disbursements, draws, repayments),
        start=1,
    ):
        debt_delta = draw - repay
        net = (receipt - payment) + debt_delta
        balance += net
        drawn += debt_delta
        if math.isfinite(drawn) and drawn < 0.0:
            if float(np.rint(drawn * 100.0)) < 0.0:
                raise ValueError(f"facility repayments exceed drawn balance in week {week}")
            drawn = 0.0
        available = limit - drawn
        net_cash.append(net)
        ending_cash.append(balance)
        drawn_balance.append(drawn)
        available_facility.append(available)
        headroom.append(balance + available)
    return {
        "receipts": receipts,
        "disbursements": disbursements,
        "facility_draws": draws,
        "facility_repayments": repayments,
        "net_cash": net_cash,
        "ending_cash": ending_cash,
        "drawn_balance": drawn_balance,
        "available_facility": available_facility,
        "headroom": headroom,
    }


def cash13_forecast(cfg: Cash13Config) -> pd.DataFrame:
    """Weekly direct-method cash forecast: receipts, disbursements, net, and
    cumulative ending cash, plus headroom when the config states a facility
    limit. When opening_drawn, facility_draws or facility_repayments are
    supplied, tracks drawn debt and unused credit separately so cash plus
    unused credit stays reconciled."""
    weeks = cfg.weeks
    receipts = _sum_flows(cfg.receipts, weeks, cfg.window_start)
    disbursements = _sum_flows(cfg.disbursements, weeks, cfg.window_start)
    has_debt = cfg.opening_drawn > 0 or bool(cfg.facility_draws) or bool(cfg.facility_repayments)
    idx = pd.RangeIndex(start=1, stop=weeks + 1, name="week")
    if cfg.facility_limit is not None and has_debt:
        frame = pd.DataFrame(_debt_frame(cfg, cfg.facility_limit, receipts, disbursements), index=idx)
    else:
        net_cash = [r - d for r, d in zip(receipts, disbursements)]
        ending_cash = list(accumulate(net_cash, initial=cfg.opening_cash))[1:]
        frame = pd.DataFrame(
            {
                "receipts": receipts,
                "disbursements": disbursements,
                "net_cash": net_cash,
                "ending_cash": ending_cash,
            },
            index=idx,
        )
        if cfg.facility_limit is not None:
            frame["headroom"] = frame["ending_cash"] + cfg.facility_limit
    for column in frame:
        if not all(math.isfinite(value) for value in frame[column]):
            raise ValueError(f"{column} contains non-finite values")
    return frame
