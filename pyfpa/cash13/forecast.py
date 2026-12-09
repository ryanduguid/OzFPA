from __future__ import annotations

import math
from datetime import date
from itertools import accumulate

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


def cash13_forecast(cfg: Cash13Config) -> pd.DataFrame:
    """Weekly direct-method cash forecast: receipts, disbursements, net, and
    cumulative ending cash, plus headroom (ending cash plus the limit) when the
    config states a facility limit. Raw cash position - no auto-draws."""
    weeks = cfg.weeks
    receipts = _sum_flows(cfg.receipts, weeks, cfg.window_start)
    disbursements = _sum_flows(cfg.disbursements, weeks, cfg.window_start)
    net_cash = [r - d for r, d in zip(receipts, disbursements)]

    ending_cash = list(accumulate(net_cash, initial=cfg.opening_cash))[1:]

    idx = pd.RangeIndex(start=1, stop=weeks + 1, name="week")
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
