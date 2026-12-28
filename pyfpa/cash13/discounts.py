# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Accounts-payable early-payment discount evaluator for the 13-week cash forecast.

Evaluates supplier prompt-payment terms (such as 2/10 net 30) by comparing the
implied annualised financing yield `d / (1 - d) * 365 / (net_days - discount_days)`
against the business's annual borrowing or opportunity rate, and checking whether
accelerating each bill into its discount week keeps weekly cash and headroom
above the configured floors.
"""

from __future__ import annotations

import math
from datetime import date, timedelta

import numpy as np
import pandas as pd

from pyfpa.cash13.forecast import (
    _debt_frame,
    _FacilityConflict,
    _require_finite,
    cash13_forecast,
)
from pyfpa.cash13.receivables import _any_bool
from pyfpa.cash13.runway import _cent_floor
from pyfpa.cash13.schemas import Cash13Config
from pyfpa.models.working_capital import _dates

COLUMNS = [
    "bill",
    "payee",
    "amount",
    "discount_due_on",
    "net_due_on",
    "discount_week",
    "net_week",
    "days_accelerated",
    "discount_amount",
    "net_payment",
    "implied_apr",
    "financing_cost",
    "net_saving",
    "liquidity_safe",
    "recommend",
]


def implied_annual_rate(discount_rate: float, discount_days: int, net_days: int) -> float:
    """Exact implied annualised financing rate of an early-payment discount."""
    if isinstance(discount_rate, bool) or not isinstance(discount_rate, (int, float)):
        raise ValueError("discount_rate must be a number")
    if not math.isfinite(discount_rate) or not 0.0 < discount_rate < 1.0:
        raise ValueError("discount_rate must be strictly between 0 and 1")
    if isinstance(discount_days, bool) or not isinstance(discount_days, int) or discount_days < 0:
        raise ValueError("discount_days must be a non-negative whole number")
    if isinstance(net_days, bool) or not isinstance(net_days, int) or net_days <= discount_days:
        raise ValueError("net_days must be a whole number strictly greater than discount_days")
    return float((discount_rate / (1.0 - discount_rate)) * (365.0 / (net_days - discount_days)))


def _checked_bills(bills: pd.DataFrame) -> pd.DataFrame:
    required = {"bill", "payee", "amount", "issued_on", "discount_rate", "discount_days", "net_days"}
    missing = required - set(bills.columns)
    if missing:
        raise ValueError(f"bills need columns {sorted(required)}; missing {sorted(missing)}")
    ids = bills["bill"].map(lambda v: str(v).strip())
    if bills["bill"].isna().any() or not all(ids):
        raise ValueError("every bill row needs a bill identifier")
    if ids.duplicated().any():
        raise ValueError("each bill must appear once")
    if bills["payee"].isna().any() or not all(isinstance(v, str) and v.strip() for v in bills["payee"]):
        raise ValueError("every bill row needs a payee name")
    amounts = pd.to_numeric(bills["amount"], errors="coerce")
    if _any_bool(bills["amount"]) or amounts.isna().any() or not (np.isfinite(amounts) & (amounts > 0)).all():
        raise ValueError("each bill amount must be a finite number above 0")
    if bills["issued_on"].isna().any():
        raise ValueError("every bill row needs an issued_on date")
    rates = pd.to_numeric(bills["discount_rate"], errors="coerce")
    if _any_bool(bills["discount_rate"]) or rates.isna().any() or not (np.isfinite(rates) & (rates > 0) & (rates < 1)).all():
        raise ValueError("each discount_rate must be strictly between 0 and 1")
    d_days = pd.to_numeric(bills["discount_days"], errors="coerce")
    n_days = pd.to_numeric(bills["net_days"], errors="coerce")
    bad_days = (
        _any_bool(bills["discount_days"])
        or _any_bool(bills["net_days"])
        or d_days.isna().any()
        or n_days.isna().any()
        or not ((d_days % 1 == 0) & (d_days >= 0) & (n_days % 1 == 0) & (n_days > d_days)).all()
    )
    if bad_days:
        raise ValueError("discount_days must be >= 0 and net_days must be a whole number > discount_days")
    return pd.DataFrame({
        "bill": bills["bill"].map(str),
        "payee": bills["payee"].astype(str),
        "amount": amounts.astype(float),
        "issued_on": _dates(bills["issued_on"], "issued_on").dt.date,
        "discount_rate": rates.astype(float),
        "discount_days": d_days.astype(int),
        "net_days": n_days.astype(int),
    })


def _week_of(target: date, start: date) -> int:
    return (target - start).days // 7 + 1


def _liquidity_safe(
    weekly: pd.DataFrame,
    cfg: Cash13Config,
    discount_week: int,
    net_week: int,
    net_payment: float,
    discount_amount: float,
    amount: float,
) -> bool:
    if discount_week < 1 or discount_week > cfg.weeks:
        return False
    # Moving a payment changes automatic draws, repayments and later interest.
    if cfg.facility_limit is not None and (cfg.auto_draw or cfg.sweep_surplus):
        payments = weekly["disbursements"].tolist()
        if discount_week == net_week:
            payments[discount_week - 1] -= discount_amount
        else:
            payments[discount_week - 1] += net_payment
            if net_week <= cfg.weeks:
                payments[net_week - 1] -= amount
        try:
            path = _debt_frame(cfg, cfg.facility_limit, weekly["receipts"].tolist(), payments)
        except _FacilityConflict:
            return False
        weekly = pd.DataFrame(path, index=weekly.index)
        _require_finite(weekly)
        # The projected balances already include the change.
        net_payment = discount_amount = 0.0
    has_facility = "headroom" in weekly.columns
    liq_col = "headroom" if has_facility else "ending_cash"
    if has_facility:
        auto_floor = float(cfg.min_cash) if cfg.auto_draw and cfg.min_cash is not None else 0.0
        liq_floor = max(cfg.headroom_buffer, cfg.min_liquidity or 0.0, auto_floor)
    else:
        liq_floor = max(cfg.min_cash or 0.0, cfg.min_liquidity or 0.0)
    enforce_cash = has_facility and cfg.min_cash is not None and not cfg.auto_draw
    liq_floor = _cent_floor(liq_floor)
    cash_floor = _cent_floor(cfg.min_cash or 0.0)
    for week in range(discount_week, cfg.weeks + 1):
        delta = -net_payment if week < net_week else discount_amount
        if _cent_floor(float(weekly.at[week, liq_col]) + delta) < liq_floor:
            return False
        if enforce_cash and _cent_floor(float(weekly.at[week, "ending_cash"]) + delta) < cash_floor:
            return False
    return True


def evaluate_early_pay_discounts(
    cfg: Cash13Config,
    bills: pd.DataFrame,
    *,
    annual_borrowing_rate: float,
) -> pd.DataFrame:
    """Rank supplier early-pay discounts by net savings and verify weekly liquidity headroom.

    Each bill is evaluated independently (not cumulatively) and assumes its full
    amount is already scheduled in `cfg.disbursements` at `net_week` when due
    inside the forecast window.
    """
    if cfg.window_start is None:
        raise ValueError("evaluate_early_pay_discounts needs cfg.window_start")
    if isinstance(annual_borrowing_rate, bool) or not isinstance(annual_borrowing_rate, (int, float)):
        raise ValueError("annual_borrowing_rate must be a number")
    if not math.isfinite(annual_borrowing_rate) or annual_borrowing_rate < 0.0:
        raise ValueError("annual_borrowing_rate must be a finite non-negative number")
    checked = _checked_bills(bills)
    weekly = cash13_forecast(cfg)
    rows: list[dict[str, object]] = []
    for row in checked.itertuples(index=False):
        disc_due = row.issued_on + timedelta(days=int(row.discount_days))
        net_due = row.issued_on + timedelta(days=int(row.net_days))
        disc_week = _week_of(disc_due, cfg.window_start)
        net_week = _week_of(net_due, cfg.window_start)
        days_acc = int(row.net_days) - int(row.discount_days)
        disc_amt = round(float(row.amount) * float(row.discount_rate), 2)
        net_pay = round(float(row.amount) - disc_amt, 2)
        apr = implied_annual_rate(float(row.discount_rate), int(row.discount_days), int(row.net_days))
        fin_cost = round(net_pay * float(annual_borrowing_rate) * days_acc / 365.0, 2)
        saving = round(disc_amt - fin_cost, 2)
        safe = _liquidity_safe(weekly, cfg, disc_week, net_week, net_pay, disc_amt, float(row.amount))
        rows.append({
            "bill": row.bill,
            "payee": row.payee,
            "amount": float(row.amount),
            "discount_due_on": disc_due,
            "net_due_on": net_due,
            "discount_week": disc_week,
            "net_week": net_week,
            "days_accelerated": days_acc,
            "discount_amount": disc_amt,
            "net_payment": net_pay,
            "implied_apr": round(apr, 6),
            "financing_cost": fin_cost,
            "net_saving": saving,
            "liquidity_safe": safe,
            "recommend": bool(saving > 0.0 and apr > float(annual_borrowing_rate) and safe),
        })
    result = pd.DataFrame(rows, columns=COLUMNS)
    if not result.empty:
        result = result.sort_values(["net_saving", "bill"], ascending=[False, True], kind="stable").reset_index(drop=True)
    return result
