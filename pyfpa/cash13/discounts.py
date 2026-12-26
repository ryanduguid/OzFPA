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
from datetime import date

import numpy as np
import pandas as pd

from pyfpa.cash13.forecast import cash13_forecast
from pyfpa.cash13.receivables import _any_bool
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


def _min_table(values: list[float]) -> list[list[float]]:
    """Upper-triangular prefix minima; ignores NaN like `val < floor`."""
    n = len(values)
    table = [[math.inf] * (n + 1) for _ in range(n)]
    for start in range(n):
        cur = math.inf
        row = table[start]
        for end in range(start, n):
            val = values[end]
            if val < cur:
                cur = val
            row[end + 1] = cur
    return table


def _range_safe(
    table: list[list[float]],
    d0: int,
    n0: int,
    weeks: int,
    net_payment: float,
    discount_amount: float,
    floor: float,
) -> bool:
    if round(table[d0][n0] - net_payment, 2) < floor:
        return False
    return not (n0 < weeks and round(table[n0][weeks] + discount_amount, 2) < floor)


def _liquidity_tables(
    weekly: pd.DataFrame,
    cfg: Cash13Config,
) -> tuple[list[list[float]], float, list[list[float]] | None, float]:
    has_facility = "headroom" in weekly.columns
    liq_col = "headroom" if has_facility else "ending_cash"
    if has_facility:
        auto_floor = float(cfg.min_cash) if cfg.auto_draw and cfg.min_cash is not None else 0.0
        liq_floor = max(cfg.headroom_buffer, cfg.min_liquidity or 0.0, auto_floor)
    else:
        liq_floor = max(cfg.min_cash or 0.0, cfg.min_liquidity or 0.0)
    liq_mins = _min_table([float(v) for v in weekly[liq_col].tolist()])
    enforce_cash = has_facility and cfg.min_cash is not None and not cfg.auto_draw
    if enforce_cash:
        cash_mins: list[list[float]] | None = _min_table([float(v) for v in weekly["ending_cash"].tolist()])
        cash_floor = round(float(cfg.min_cash or 0.0), 2)
    else:
        cash_mins = None
        cash_floor = 0.0
    return liq_mins, round(liq_floor, 2), cash_mins, cash_floor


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
    if checked.empty:
        return pd.DataFrame(columns=COLUMNS)
    weekly = cash13_forecast(cfg)
    liq_mins, liq_floor, cash_mins, cash_floor = _liquidity_tables(weekly, cfg)
    start_ord = cfg.window_start.toordinal()
    weeks = cfg.weeks
    rate = float(annual_borrowing_rate)
    from_ordinal = date.fromordinal

    col_bill: list[str] = checked["bill"].tolist()
    col_payee: list[str] = checked["payee"].tolist()
    col_amount: list[float] = []
    col_disc_due: list[date] = []
    col_net_due: list[date] = []
    col_disc_week: list[int] = []
    col_net_week: list[int] = []
    col_days_acc: list[int] = []
    col_disc_amt: list[float] = []
    col_net_pay: list[float] = []
    col_apr: list[float] = []
    col_fin_cost: list[float] = []
    col_saving: list[float] = []
    col_safe: list[bool] = []
    col_rec: list[bool] = []

    for amount, issued_on, disc_rate, disc_days, net_days in zip(
        checked["amount"].tolist(),
        checked["issued_on"].tolist(),
        checked["discount_rate"].tolist(),
        checked["discount_days"].tolist(),
        checked["net_days"].tolist(),
        strict=True,
    ):
        iss_ord = issued_on.toordinal()
        disc_ord = iss_ord + disc_days
        net_ord = iss_ord + net_days
        disc_week = (disc_ord - start_ord) // 7 + 1
        net_week = (net_ord - start_ord) // 7 + 1
        days_acc = net_days - disc_days
        disc_amt = round(amount * disc_rate, 2)
        net_pay = round(amount - disc_amt, 2)
        apr = (disc_rate / (1.0 - disc_rate)) * (365.0 / days_acc)
        fin_cost = round(net_pay * rate * days_acc / 365.0, 2)
        saving = round(disc_amt - fin_cost, 2)
        if 1 <= disc_week <= weeks:
            d0 = disc_week - 1
            n0 = min(max(net_week - 1, d0), weeks)
            safe = _range_safe(liq_mins, d0, n0, weeks, net_pay, disc_amt, liq_floor) and (
                cash_mins is None
                or _range_safe(cash_mins, d0, n0, weeks, net_pay, disc_amt, cash_floor)
            )
        else:
            safe = False
        col_amount.append(amount)
        col_disc_due.append(from_ordinal(disc_ord))
        col_net_due.append(from_ordinal(net_ord))
        col_disc_week.append(disc_week)
        col_net_week.append(net_week)
        col_days_acc.append(days_acc)
        col_disc_amt.append(disc_amt)
        col_net_pay.append(net_pay)
        col_apr.append(round(apr, 6))
        col_fin_cost.append(fin_cost)
        col_saving.append(saving)
        col_safe.append(safe)
        col_rec.append(saving > 0.0 and apr > rate and safe)

    result = pd.DataFrame({
        "bill": col_bill,
        "payee": col_payee,
        "amount": col_amount,
        "discount_due_on": col_disc_due,
        "net_due_on": col_net_due,
        "discount_week": col_disc_week,
        "net_week": col_net_week,
        "days_accelerated": col_days_acc,
        "discount_amount": col_disc_amt,
        "net_payment": col_net_pay,
        "implied_apr": col_apr,
        "financing_cost": col_fin_cost,
        "net_saving": col_saving,
        "liquidity_safe": col_safe,
        "recommend": col_rec,
    })
    return result.sort_values(["net_saving", "bill"], ascending=[False, True], kind="stable").reset_index(drop=True)
