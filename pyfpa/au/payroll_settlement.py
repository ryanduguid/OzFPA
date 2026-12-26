# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Payroll liabilities and their settlement: when each payroll cost is owed and paid.

`payroll_forecast` gives monthly costs, and its cash view treats them as paid in
the month incurred. This module turns those costs into dated settlement events
and keeps three dates apart: the obligation date (when the liability arises),
the due date (from a rule the caller supplies for each component) and the cash
date (when the forecast pays). Monthly cash, month-end liabilities and 13-week
flows are all derived from the same events, so they cannot disagree.

This is a forecast allocation, not a payroll calculation. By default each
month's gross pay is split equally across that month's paydays, and PAYG
withholding is a declared average rate. Alternatively the caller passes each
role's pay and Schedule 1 withholding for each payday, worked out by the native
calculator (`pyfpa.io.native_tax`); this module only reconciles and dates them.
Leave provisions are accruals and have no settlement here. No statutory calendar lives in this
module: due-date rules are passed in.
"""

from __future__ import annotations

import math
from collections import Counter, defaultdict
from collections.abc import Callable, Iterator, Mapping, Sequence
from contextlib import contextmanager
from dataclasses import dataclass
from datetime import date, timedelta
from decimal import Context, Decimal, DecimalException, Inexact, localcontext

import numpy as np
import pandas as pd

from pyfpa._totals import check_gap
from pyfpa.au.payg_withholding import RoleWithholding
from pyfpa.cash13.schemas import WeeklyFlow

DueRule = Callable[[date], date]

# Components whose liability arises on each payday, and those that accrue monthly.
PAYDAY_COMPONENTS = ("net_wages", "payg_withholding", "super_guarantee")
MONTHLY_COMPONENTS = ("payroll_tax", "workers_comp")
COMPONENTS = PAYDAY_COMPONENTS + MONTHLY_COMPONENTS


def _require_amount(amount: float, component: str, period: pd.Period) -> None:
    if not math.isfinite(amount) or amount < 0:
        raise ValueError(f"{component} for {period} must be a finite amount of 0 or more")


@dataclass(frozen=True)
class SettlementEvent:
    component: str
    source_period: pd.Period
    obligation_date: date
    due_date: date
    cash_date: date
    amount: float

    def __post_init__(self) -> None:
        if self.component not in COMPONENTS:
            raise ValueError(f"unknown component {self.component!r}")
        _require_amount(self.amount, self.component, self.source_period)
        if self.due_date < self.obligation_date:
            raise ValueError(f"{self.component} for {self.source_period} falls due before it arises")
        if self.cash_date < self.obligation_date:
            raise ValueError(f"{self.component} for {self.source_period} would be paid before it arises")


def _event(component: str, period: pd.Period, obligation: date, amount: float,
           due_rules: Mapping[str, DueRule], early: Mapping[str, int]) -> SettlementEvent:
    due = obligation if component == "net_wages" else due_rules[component](obligation)
    cash = due - timedelta(days=early.get(component, 0))
    return SettlementEvent(component, period, obligation, due, cash, amount)


@contextmanager
def _exact() -> Iterator[None]:
    """Decimal arithmetic that refuses to round, whatever precision the caller's context sets."""
    try:
        with localcontext(Context(prec=28)) as context:
            context.traps[Inexact] = True
            yield
    except DecimalException as exc:
        raise ValueError("role_withholding amounts cannot be added exactly") from exc


def _role_pays(
    role_withholding: Sequence[RoleWithholding], paydays: Sequence[date],
) -> tuple[dict[date, tuple[Decimal, Decimal]], Counter[date]]:
    """Each payday's gross and withholding across its role payments, and how many there are."""
    declared = set(paydays)
    scheduled: dict[date, tuple[Decimal, Decimal]] = {}
    counts: Counter[date] = Counter()
    seen: set[tuple[str, date]] = set()
    for result in role_withholding:
        payment = result.payment
        key = (payment.role_name, payment.payday)
        if key in seen:
            raise ValueError("role_withholding repeats a role and payday")
        seen.add(key)
        if payment.payday not in declared:
            raise ValueError("role_withholding contains an undeclared payday")
        counts[payment.payday] += 1
        gross_before, tax_before = scheduled.get(payment.payday, (Decimal(0), Decimal(0)))
        with _exact():
            scheduled[payment.payday] = (gross_before + payment.earnings, tax_before + result.withholding)
    return scheduled, counts


def _reconciled_withholding(
    period: pd.Period, row: pd.Series, days: Sequence[date],
    scheduled: Mapping[date, tuple[Decimal, Decimal]], counts: Counter[date],
) -> float:
    """The month's scheduled withholding, once its role pays reconcile to the frame's gross."""
    if row["bonuses"] != 0:
        raise ValueError("role_withholding supports regular earnings only, not bonuses")
    gross = float(row["gross_wages"])
    if not math.isfinite(gross) or gross < 0:
        raise ValueError(f"role_withholding earnings do not reconcile to {period}")
    with _exact():
        actual = sum((scheduled.get(day, (Decimal(0), Decimal(0)))[0] for day in days), Decimal(0))
        tolerance = Decimal("0.005") * max(sum(counts[day] for day in days), 1)
        if abs(actual - Decimal(str(gross))) > tolerance:
            raise ValueError(f"role_withholding earnings do not reconcile to {period}")
        withholding = sum((scheduled[day][1] for day in days if day in scheduled), Decimal(0))
    if gross and any(day not in scheduled for day in days):
        raise ValueError(f"role_withholding is missing a payday in {period}")
    return float(withholding)


def _rate_split(gross: float, rate: float, period: pd.Period) -> tuple[float, float]:
    _require_amount(gross, "gross wages and bonuses", period)
    net, tax = gross * (1 - rate), gross * rate
    if gross and (not net or (rate and not tax)):
        raise ValueError(f"{period} gross wages are too small to split into net wages and withholding")
    return net, tax


def _payday_shares(
    amounts: Mapping[str, float], count: int, has_roles: bool, period: pd.Period,
) -> dict[str, float]:
    shares = {}
    components = PAYDAY_COMPONENTS[2:] if has_roles else PAYDAY_COMPONENTS
    for component in components:
        amount = amounts[component]
        _require_amount(amount, component, period)
        share = amount / max(count, 1)
        if amount and not share:
            raise ValueError(f"{component} for {period} is too small to split across paydays")
        shares[component] = share
    return shares


def settlement_events(
    payroll: pd.DataFrame,
    paydays: Sequence[date],
    *,
    payg_withholding_rate_assumption: float | None = None,
    due_rules: Mapping[str, DueRule],
    pay_days_before_due: Mapping[str, int] | None = None,
    role_withholding: Sequence[RoleWithholding] | None = None,
) -> list[SettlementEvent]:
    """Dated settlement events for a `payroll_forecast` frame.

    `due_rules` maps each component other than net wages, which fall due on the
    payday, to a function from its obligation date to its due date.
    `pay_days_before_due` moves a component's cash date that many days before
    its due date (default 0: paid when due).
    Supply either the existing average-rate assumption or explicit per-role
    calculator results. Schedule mode uses their actual gross by payday and
    reconciles the month's earnings to the frame within half a cent a payment,
    as each payment is in whole cents. Retain the
    results' evidence separately; settlement events are cash projections.
    """
    rate = 0.0
    if role_withholding is None:
        if payg_withholding_rate_assumption is None or not 0 <= payg_withholding_rate_assumption < 1:
            raise ValueError("payg_withholding_rate_assumption must be at least 0 and below 1")
        rate = payg_withholding_rate_assumption
    elif payg_withholding_rate_assumption is not None:
        raise ValueError("choose either the average-rate assumption or role_withholding")
    if "net_wages" in due_rules:
        raise ValueError("net_wages fall due on each payday, so due_rules cannot move them")
    early = pay_days_before_due or {}
    for name, mapping in (("due_rules", due_rules), ("pay_days_before_due", early)):
        unknown = sorted(set(mapping) - set(COMPONENTS))
        if unknown:
            raise ValueError(f"{name} names an unknown component: " + ", ".join(unknown))
    if any(isinstance(days, bool) or not isinstance(days, int) or days < 0 for days in early.values()):
        raise ValueError("pay_days_before_due must be whole days, 0 or more")
    if len(set(paydays)) != len(paydays):
        raise ValueError("paydays are repeated")
    months = payroll.index
    by_month: dict[pd.Period, list[date]] = {period: [] for period in months}
    for day in sorted(paydays):
        period = pd.Period(day, freq="M")
        if period not in by_month:
            raise ValueError(f"payday {day.isoformat()} falls outside the payroll months")
        by_month[period].append(day)

    scheduled: Mapping[date, tuple[Decimal, Decimal]] = {}
    counts: Counter[date] = Counter()
    if role_withholding is not None:
        scheduled, counts = _role_pays(role_withholding, paydays)

    events: list[SettlementEvent] = []
    for period, row in payroll.iterrows():
        gross = float(row["gross_wages"] + row["bonuses"])
        days = by_month[period]
        if role_withholding is not None:
            withholding = _reconciled_withholding(period, row, days, scheduled, counts)
            net_wages = gross - withholding
        else:
            net_wages, withholding = _rate_split(gross, rate, period)
        amounts = {
            "net_wages": net_wages,
            "payg_withholding": withholding,
            "super_guarantee": float(row["super_guarantee"]),
            "payroll_tax": float(row["payroll_tax"]),
            "workers_comp": float(row["workers_comp"]),
        }
        for component, amount in amounts.items():
            if amount and component != "net_wages" and component not in due_rules:
                raise ValueError(f"{component} has costs but no due rule")
        if not days and any(amounts[c] for c in PAYDAY_COMPONENTS):
            raise ValueError(f"{period} has payroll costs but no payday")
        shares = _payday_shares(amounts, len(days), role_withholding is not None, period)
        for day in days:
            for component in PAYDAY_COMPONENTS:
                if role_withholding is not None and component != "super_guarantee":
                    gross_pay, withheld_pay = scheduled.get(day, (Decimal(0), Decimal(0)))
                    with _exact():
                        amount = float(withheld_pay if component == "payg_withholding" else gross_pay - withheld_pay)
                else:
                    amount = shares[component]
                if amount:
                    events.append(_event(component, period, day, amount,
                                         due_rules, early))
        month_end = period.end_time.date()
        for component in MONTHLY_COMPONENTS:
            if amounts[component]:
                events.append(_event(component, period, month_end, amounts[component], due_rules, early))
    return events


def monthly_settlement(events: Sequence[SettlementEvent], months: pd.PeriodIndex) -> pd.DataFrame:
    """Obligations, cash and closing liability by component and month.

    An obligation before the first month opens the liability; cash dated after
    the last month leaves the amount in closing liability. `months` must run
    consecutively: a skipped month would drop its obligations from the roll-forward.
    """
    return _settlement(events, months)[0]


def _validate_months(months: pd.PeriodIndex) -> None:
    if not isinstance(months, pd.PeriodIndex) or months.freqstr != "M" or not (
            len(months) and months.is_unique and months.is_monotonic_increasing
            and len(months) == months[-1].ordinal - months[0].ordinal + 1):
        raise ValueError("months must be a monthly PeriodIndex running consecutively, without gaps or repeats")


def _settlement(
    events: Sequence[SettlementEvent], months: pd.PeriodIndex
) -> tuple[pd.DataFrame, dict[str, float]]:
    """Keep the opening balances for the balance sheet, before the first month's movements."""
    _validate_months(months)
    first = months[0]
    n_months = len(months)
    first_ym = int(first.year) * 12 + int(first.month) - 1
    outstanding: dict[str, list[float]] = defaultdict(list)
    accrued: dict[str, list[list[float]]] = {c: [[] for _ in range(n_months)] for c in COMPONENTS}
    paid: dict[str, list[list[float]]] = {c: [[] for _ in range(n_months)] for c in COMPONENTS}
    for event in events:
        ob = event.obligation_date
        cd = event.cash_date
        start_idx = ob.year * 12 + ob.month - 1 - first_ym
        end_idx = cd.year * 12 + cd.month - 1 - first_ym
        comp = event.component
        amt = event.amount
        if start_idx < 0 <= end_idx:
            outstanding[comp].append(amt)
        if 0 <= start_idx < n_months:
            accrued[comp][start_idx].append(amt)
        if 0 <= end_idx < n_months:
            paid[comp][end_idx].append(amt)

    month_labels = months.astype(str).tolist()
    columns: dict[str, np.ndarray] = {}
    opening: dict[str, float] = {}
    cash_cols: list[np.ndarray] = []
    for component in COMPONENTS:
        open_items = outstanding[component]
        opening[component] = closing = sum(open_items, 0.0)
        residual = check_gap([*open_items, -closing], f"opening {component}")
        costs = np.zeros(n_months, dtype=np.float64)
        payments = np.zeros(n_months, dtype=np.float64)
        acc_buckets = accrued[component]
        pay_buckets = paid[component]
        for idx, due in enumerate(acc_buckets):
            if due:
                costs[idx] = sum(due, 0.0)
        for idx, cash in enumerate(pay_buckets):
            if cash:
                payments[idx] = sum(cash, 0.0)
        deltas = np.empty(n_months + 1, dtype=np.float64)
        deltas[0] = closing
        deltas[1:] = costs - payments
        with np.errstate(over="ignore", invalid="ignore"):
            balances = np.cumsum(deltas)[1:]
        costs_list = costs.tolist()
        payments_list = payments.tolist()
        balances_list = balances.tolist()
        for idx in range(n_months):
            due = acc_buckets[idx]
            cash = pay_buckets[idx]
            cost = costs_list[idx]
            payment = payments_list[idx]
            label = f"{component} in {month_labels[idx]}"
            cost_gap = check_gap([*due, -cost], f"obligations for {label}") if due else 0.0
            cash_gap = check_gap([*cash, -payment], f"payments for {label}") if cash else 0.0
            end_balance = balances_list[idx]
            residual = check_gap(
                [closing, cost, -payment, -end_balance, residual, cost_gap, -cash_gap],
                f"closing {label}",
            )
            closing = end_balance
        columns[f"{component}_obligations"] = costs
        columns[f"{component}_cash"] = payments
        columns[f"{component}_closing"] = balances
        cash_cols.append(payments)
    with np.errstate(over="ignore", invalid="ignore"):
        total_cash = np.sum(cash_cols, axis=0)
    columns["total_cash"] = total_cash
    cash_lists = [c.tolist() for c in cash_cols]
    total_list = total_cash.tolist()
    for idx, row_vals in enumerate(zip(*cash_lists, total_list, strict=True)):
        check_gap([*row_vals[:-1], -row_vals[-1]], f"payroll cash in {month_labels[idx]}")
    return pd.DataFrame(columns, index=months), opening


def settlement_weekly_flows(events: Sequence[SettlementEvent], window_start: date,
                            weeks: int = 13) -> list[WeeklyFlow]:
    """Disbursements for the 13-week forecast; payments outside the window are left out."""
    if isinstance(weeks, bool) or not isinstance(weeks, int) or weeks < 1:
        raise ValueError("weeks must be a whole number of weeks, 1 or more")
    flows = []
    for event in events:
        offset = (event.cash_date - window_start).days
        if 0 <= offset < weeks * 7:
            flows.append(WeeklyFlow(name=f"{event.component} {event.source_period}",
                                    amount=event.amount, start_week=offset // 7 + 1))
    return flows
