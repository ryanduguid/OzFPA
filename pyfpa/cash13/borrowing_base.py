# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Asset-based borrowing-base revolver capacity for the 13-week cash forecast.

Computes weekly eligible receivables (strictly younger than `max_ar_age_days`,
90 days by default) and optional eligible inventory multiplied by their advance
rates less reserves, then caps weekly revolving credit availability at
`min(facility_limit, borrowing_base)` and flags any overadvance where drawn
debt exceeds the effective weekly borrowing limit.
"""

from __future__ import annotations

import math

import numpy as np
import pandas as pd
from pydantic import BaseModel, ConfigDict, Field, field_validator

from pyfpa.cash13.forecast import _apply_policy, _sum_flows
from pyfpa.cash13.receivables import _any_bool
from pyfpa.cash13.schemas import Cash13Config, require_int, require_number
from pyfpa.models.working_capital import _dates

_STRICT = ConfigDict(extra="forbid", allow_inf_nan=False)


class BorrowingBaseConfig(BaseModel):
    """Advance rates, ageing cutoff and reserves for an asset-based revolver."""

    model_config = _STRICT

    ar_advance_rate: float = Field(default=0.85, gt=0, le=1)
    max_ar_age_days: int = Field(default=90, ge=1)
    inventory_advance_rate: float = Field(default=0.0, ge=0, le=1)
    reserves: float = Field(default=0.0, ge=0)

    @field_validator("ar_advance_rate", "inventory_advance_rate", "reserves", mode="before")
    @classmethod
    def _num(cls, value: object) -> object:
        return require_number(value, "borrowing base parameter")

    @field_validator("max_ar_age_days", mode="before")
    @classmethod
    def _age_int(cls, value: object) -> object:
        return require_int(value, "max_ar_age_days")


def _checked_receivables(receivables: pd.DataFrame, weeks: int) -> pd.DataFrame:
    missing = {"invoice", "amount", "issued_on"} - set(receivables.columns)
    if missing:
        raise ValueError(f"receivables need columns invoice, amount and issued_on; missing {sorted(missing)}")
    ids = receivables["invoice"].map(lambda v: str(v).strip())
    if receivables["invoice"].isna().any() or not all(ids):
        raise ValueError("every receivable row needs an invoice identifier")
    if ids.duplicated().any():
        raise ValueError("each invoice must appear once in receivables")
    amounts = pd.to_numeric(receivables["amount"], errors="coerce")
    if _any_bool(receivables["amount"]) or amounts.isna().any() or not (np.isfinite(amounts) & (amounts > 0)).all():
        raise ValueError("each receivable amount must be a finite number above 0")
    if receivables["issued_on"].isna().any():
        raise ValueError("every receivable row needs an issued_on date")
    issued = _dates(receivables["issued_on"], "issued_on").dt.date
    if "week" in receivables.columns:
        raw_week = receivables["week"]
        parsed = pd.to_numeric(raw_week, errors="coerce")
        placed = parsed.dropna()
        bad = _any_bool(raw_week) or (parsed.isna() & raw_week.notna()).any()
        if bad or not ((placed % 1 == 0) & placed.between(1, weeks)).all():
            raise ValueError(f"each receivable collection week must be a whole number from 1 to {weeks} or missing")
        week_col = parsed.astype("Int64")
    else:
        week_col = pd.Series([pd.NA] * len(receivables), index=receivables.index, dtype="Int64")
    return pd.DataFrame({"amount": amounts.astype(float), "issued_on": issued, "week": week_col})


def _checked_inventory(inventory_by_week: list[float] | None, weeks: int) -> list[float]:
    if inventory_by_week is None:
        return [0.0] * weeks
    if len(inventory_by_week) != weeks:
        raise ValueError(f"inventory_by_week must have {weeks} values, got {len(inventory_by_week)}")
    values: list[float] = []
    for idx, value in enumerate(inventory_by_week, start=1):
        if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value) or value < 0:
            raise ValueError(f"inventory_by_week[{idx}] must be a finite non-negative number")
        values.append(float(value))
    return values


def _int_to_float(total: int, exp: int) -> float:
    """Convert an exact positive binary-scaled integer to float with no double rounding."""
    if total == 0:
        return 0.0
    extra = total.bit_length() - 55
    if extra > 0:
        sticky = 1 if (total & ((1 << extra) - 1)) else 0
        total = (total >> extra) | sticky
        exp += extra
    return math.ldexp(total, exp)


def _weekly_ar_totals(
    ar: pd.DataFrame,
    start_ord: int,
    weeks: int,
    max_ar_age_days: int,
) -> tuple[list[float], list[float]]:
    """Accumulate exact weekly eligible and ineligible AR totals in O(N + W)."""
    spans: list[tuple[int, int, int, int, int]] = []
    min_exp: int | None = None
    frexp = math.frexp
    ldexp = math.ldexp
    for amount, issued_on, coll_week in zip(
        ar["amount"].tolist(),
        ar["issued_on"].tolist(),
        ar["week"].tolist(),
        strict=True,
    ):
        iss_ord = issued_on.toordinal()
        open_w = max(0, (iss_ord - start_ord) // 7)
        end_w = weeks if coll_week is pd.NA else min(weeks, coll_week - 1)
        if open_w >= end_w:
            continue
        age_w = (iss_ord + max_ar_age_days - start_ord) // 7
        mant_f, exp = frexp(amount)
        mant = int(ldexp(mant_f, 53))
        exp -= 53
        if min_exp is None or exp < min_exp:
            min_exp = exp
        spans.append((open_w, end_w, age_w, mant, exp))

    elig_diff = [0] * (weeks + 1)
    inelig_diff = [0] * (weeks + 1)
    base_exp = 0 if min_exp is None else min_exp
    for open_w, end_w, age_w, mant, exp in spans:
        val = mant << (exp - base_exp)
        if age_w > open_w:
            elig_end = age_w if age_w < end_w else end_w
            elig_diff[open_w] += val
            elig_diff[elig_end] -= val
            if elig_end < end_w:
                inelig_diff[elig_end] += val
                inelig_diff[end_w] -= val
        else:
            inelig_diff[open_w] += val
            inelig_diff[end_w] -= val

    elig_totals: list[float] = []
    inelig_totals: list[float] = []
    elig_acc = 0
    inelig_acc = 0
    for w in range(weeks):
        elig_acc += elig_diff[w]
        inelig_acc += inelig_diff[w]
        elig_totals.append(_int_to_float(elig_acc, base_exp))
        inelig_totals.append(_int_to_float(inelig_acc, base_exp))
    return elig_totals, inelig_totals


def borrowing_base_schedule(
    cfg: Cash13Config,
    receivables: pd.DataFrame,
    base: BorrowingBaseConfig,
    *,
    inventory_by_week: list[float] | None = None,
) -> pd.DataFrame:
    """Weekly eligible AR, ineligible AR, borrowing base and effective facility limit."""
    if cfg.window_start is None:
        raise ValueError("borrowing_base_schedule needs cfg.window_start to age receivables each week")
    ar = _checked_receivables(receivables, cfg.weeks)
    inventory = _checked_inventory(inventory_by_week, cfg.weeks)
    elig_totals, inelig_totals = _weekly_ar_totals(
        ar, cfg.window_start.toordinal(), cfg.weeks, base.max_ar_age_days
    )
    ar_rate = base.ar_advance_rate
    inv_rate = base.inventory_advance_rate
    reserves = base.reserves
    limit = cfg.facility_limit
    elig_col: list[float] = []
    inelig_col: list[float] = []
    bb_col: list[float] = []
    eff_col: list[float] = []
    for eligible, ineligible, inv in zip(elig_totals, inelig_totals, inventory, strict=True):
        bb = max(0.0, eligible * ar_rate + inv * inv_rate - reserves)
        eff = min(limit, bb) if limit is not None else bb
        elig_col.append(round(eligible, 2))
        inelig_col.append(round(ineligible, 2))
        bb_col.append(round(bb, 2))
        eff_col.append(round(eff, 2))
    return pd.DataFrame(
        {
            "eligible_ar": elig_col,
            "ineligible_ar": inelig_col,
            "borrowing_base": bb_col,
            "effective_limit": eff_col,
        },
        index=pd.RangeIndex(start=1, stop=cfg.weeks + 1, name="week"),
    )


def _week_record(
    flows: tuple[float, float, float, float],
    balance: float,
    drawn: float,
    sched_row: pd.Series,
    cfg: Cash13Config,
) -> dict[str, float | bool]:
    receipt, payment, week_draw, week_repay = flows
    eff_limit = float(sched_row["effective_limit"])
    overadvance = max(0.0, drawn - eff_limit)
    available = max(0.0, eff_limit - drawn)
    headroom = balance + available
    rec: dict[str, float | bool] = {
        "receipts": receipt,
        "disbursements": payment,
        "facility_draws": week_draw,
        "facility_repayments": week_repay,
        "net_cash": (receipt - payment) + (week_draw - week_repay),
        "ending_cash": balance,
        "drawn_balance": drawn,
        "eligible_ar": float(sched_row["eligible_ar"]),
        "ineligible_ar": float(sched_row["ineligible_ar"]),
        "borrowing_base": float(sched_row["borrowing_base"]),
        "effective_limit": eff_limit,
        "overadvance": round(overadvance, 2),
        "overadvance_breach": round(overadvance, 2) > 0.0,
        "available_facility": available,
        "headroom": headroom,
    }
    if cfg.min_liquidity is not None:
        floor = float(np.rint(cfg.min_liquidity * 100.0)) / 100.0
        rec["min_liquidity_breach"] = round(headroom, 2) < floor
    return rec


def borrowing_base_forecast(
    cfg: Cash13Config,
    receivables: pd.DataFrame,
    base: BorrowingBaseConfig,
    *,
    inventory_by_week: list[float] | None = None,
) -> pd.DataFrame:
    """Weekly 13-week forecast with revolver availability capped by the borrowing base."""
    if cfg.facility_rate is not None:
        raise ValueError("borrowing_base_forecast does not support facility_rate")
    schedule = borrowing_base_schedule(cfg, receivables, base, inventory_by_week=inventory_by_week)
    receipts = _sum_flows(cfg.receipts, cfg.weeks, cfg.window_start)
    disbursements = _sum_flows(cfg.disbursements, cfg.weeks, cfg.window_start)
    sched_draws = _sum_flows(cfg.facility_draws, cfg.weeks, cfg.window_start)
    sched_repay = _sum_flows(cfg.facility_repayments, cfg.weeks, cfg.window_start)
    balance, drawn = cfg.opening_cash, cfg.opening_drawn
    records: list[dict[str, float | bool]] = []
    for week in range(1, cfg.weeks + 1):
        i = week - 1
        eff_limit = float(schedule.at[week, "effective_limit"])
        balance += (receipts[i] - disbursements[i]) + (sched_draws[i] - sched_repay[i])
        drawn += sched_draws[i] - sched_repay[i]
        if drawn < 0.0:
            if float(np.rint(drawn * 100.0)) < 0.0:
                raise ValueError(f"facility repayments exceed drawn balance in week {week}")
            drawn = 0.0
        balance, drawn, auto_d, auto_r = _apply_policy(balance, drawn, eff_limit, cfg)
        flows = (receipts[i], disbursements[i], sched_draws[i] + auto_d, sched_repay[i] + auto_r)
        records.append(_week_record(flows, balance, drawn, schedule.loc[week], cfg))
    return pd.DataFrame(records, index=pd.RangeIndex(start=1, stop=cfg.weeks + 1, name="week"))
