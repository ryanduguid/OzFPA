# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Three-way forecast: profit and loss, balance sheet and cash flow from one configuration.

The statements share the drivers of `cashflow_from_config`. The balance sheet
rolls each balance forward on its own: receivables, stock and payables from the
working-capital model, fixed assets from capex less D&A, debt from its schedule,
tax, GST and payroll liabilities from what accrues less what is paid, and equity
from net income. Cash comes from the cash flow statement. `check_balance` is
assets less liabilities and equity, so a cash flow that missed a non-cash item
shows there; it is nil in every month.

Two optional layers use the pack's timing code unchanged:

- `gst`: net GST from `monthly_gst` on revenue and on purchases of stock,
  operating expenses and capex, paid or refunded on `bas_schedule`'s due dates.
  Receivables and payables carry GST on their taxable and creditable shares;
  operating expenses and capex are paid with their GST in the month.
  `opening_balances.gst_payable` is the net GST owed at the start for the BAS
  period holding the month before it, settled on that period's due date.
- `payroll`: events from `settlement_events`, whose due-date rules (such as
  `paygw_due_rule` and `super_due_rule`) set when PAYG withholding, super and
  the other payroll costs are paid. Obligations in a forecast month are its
  payroll expense; unpaid amounts are payroll liabilities, and an obligation
  before the first month is an opening liability.

Opening receivables and payables are stated excluding GST, as in the
configuration; their GST is added on the balance sheet. Opening equity is the
opening net assets. Leave provisions, GST on bad debts and deferred tax are not
modelled.
"""

from __future__ import annotations

from collections.abc import Sequence
from dataclasses import dataclass

import pandas as pd

from pyfpa._totals import FLOW_TOLERANCE, check_gap
from pyfpa.au.gst import GstAssumptions, bas_schedule, monthly_gst
from pyfpa.au.payroll_settlement import (
    COMPONENTS,
    SettlementEvent,
    _settlement,
)
from pyfpa.config._snapshot import _validated_snapshot
from pyfpa.config.schemas import EntityConfig, OpeningBalances
from pyfpa.models.cashflow import _compose, _require_finite_columns
from pyfpa.models.periods import month_index

_OTHER_PAYROLL = ("net_wages", "payroll_tax", "workers_comp")


@dataclass(frozen=True)
class ThreeWayForecast:
    """Monthly statements; the balance sheet adds an opening row for the month before."""

    profit_and_loss: pd.DataFrame
    balance_sheet: pd.DataFrame
    cash_flow: pd.DataFrame


def _opening_and_closing(opening: float, closing: pd.Series) -> pd.Series:
    index = pd.PeriodIndex([closing.index[0] - 1]).append(closing.index)
    return pd.Series([opening, *closing], index=index, dtype=float)


def _payroll_layer(
    payroll: Sequence[SettlementEvent], months: pd.PeriodIndex
) -> tuple[pd.DataFrame | None, dict[str, tuple[float, pd.Series]]]:
    """Accrued cost and cash paid by month, and each liability's opening and closing balances."""
    zero = pd.Series(0.0, index=months)
    groups = {"paygw_payable": ("payg_withholding",), "super_payable": ("super_guarantee",),
              "other_payroll_payable": _OTHER_PAYROLL}
    if not payroll:
        return None, dict.fromkeys(groups, (0.0, zero))
    settled, opening = _settlement(payroll, months)
    costs = pd.DataFrame({
        "cost": settled[[f"{c}_obligations" for c in COMPONENTS]].sum(axis=1),
        "paid": settled["total_cash"],
    })
    balances = {}
    for month, row in settled.iterrows():
        check_gap([*(row[f"{c}_obligations"] for c in COMPONENTS), -costs.at[month, "cost"]],
                     f"payroll cost in {month}")
    for name, components in groups.items():
        closing = sum((settled[f"{c}_closing"] for c in components), zero)
        start = sum(opening[c] for c in components)
        check_gap([*(opening[c] for c in components), -start], f"opening {name}")
        for month in months:
            check_gap([*(settled.at[month, f"{c}_closing"] for c in components), -closing.at[month]],
                         f"{name} in {month}")
        balances[name] = (start, closing)
    return costs, balances


@dataclass(frozen=True)
class _GstLayer:
    sales_rate: float
    purchases_rate: float
    cash: pd.Series
    payable: pd.Series


def _gst_layer(gst: GstAssumptions, forecast: pd.DataFrame, wc: pd.DataFrame, opening: OpeningBalances) -> _GstLayer:
    """Net GST accrued by month, the GST cash it moves and the balance owed until each BAS is paid."""
    rate = gst.resolved_rate()
    sales_rate, purchases_rate = rate * gst.taxable_sales_pct, rate * gst.creditable_purchases_pct
    stock = wc["purchases"] if "purchases" in wc else forecast["cogs"] + wc["d_inventory"]
    accrued = monthly_gst(forecast["revenue"], stock + forecast["opex"] + forecast["capex"], gst)
    net = accrued["net_gst"]
    if opening.gst_payable:
        # The opening balance joins the BAS period of the month before the start.
        before = pd.Series([opening.gst_payable], index=pd.PeriodIndex([net.index[0] - 1], freq="M"))
        net = pd.concat([before, net])
    schedule = bas_schedule(net, gst)
    due = pd.PeriodIndex([pd.Period(day, freq="M") for day in schedule["due_date"]], freq="M")
    bas_paid = schedule["amount"].astype(float).groupby(due).sum().reindex(forecast.index, fill_value=0.0)
    ar, ap = wc["ar"] * sales_rate, wc["ap"] * purchases_rate
    prior_ar = ar.shift(1, fill_value=opening.ar * sales_rate)
    prior_ap = ap.shift(1, fill_value=opening.ap * purchases_rate)
    output, credit = accrued["output_gst"], accrued["input_gst"]
    cash = output - (ar - prior_ar) - credit + (ap - prior_ap) - bas_paid
    # Check the individual balances before a rounded movement can hide a credit.
    for month, *terms in zip(cash.index, output, -ar, prior_ar, -credit, ap, -prior_ap, -bas_paid, -cash, strict=True):
        check_gap(terms, f"GST cash in {month}")
    return _GstLayer(sales_rate, purchases_rate, cash, opening.gst_payable + (accrued["net_gst"] - bas_paid).cumsum())


def _balance_sheet(
    assets: dict[str, tuple[float, pd.Series]],
    liabilities: dict[str, tuple[float, pd.Series]],
    net_income: pd.Series,
) -> pd.DataFrame:
    """Opening and closing balances, with equity rolled by net income and the balance check."""
    sheet = pd.DataFrame({name: _opening_and_closing(*pair) for name, pair in (assets | liabilities).items()})
    sheet["total_assets"] = sheet[list(assets)].sum(axis=1)
    sheet["total_liabilities"] = sheet[list(liabilities)].sum(axis=1)
    opening_equity = float(sheet["total_assets"].iloc[0] - sheet["total_liabilities"].iloc[0])
    sheet["equity"] = _opening_and_closing(opening_equity, opening_equity + net_income.cumsum())
    sheet["check_balance"] = sheet["total_assets"] - sheet["total_liabilities"] - sheet["equity"]
    _require_finite_columns(sheet, sheet.columns)
    for month, row in sheet.iterrows():
        check_gap([*(row[k] for k in assets), -row["total_assets"]], f"total assets in {month}")
        check_gap([*(row[k] for k in liabilities), -row["total_liabilities"]], f"total liabilities in {month}")
        check_gap([row["total_assets"], -row["total_liabilities"], -row["equity"]], f"balance sheet in {month}")
    return sheet


def _cash_flow(forecast: pd.DataFrame, payroll: pd.DataFrame | None, gst_cash: pd.Series,
               opening_cash: float) -> pd.DataFrame:
    """The cash flow statement: the forecast's operating cash plus GST, then capex and debt repaid."""
    zero = pd.Series(0.0, index=forecast.index)
    operating = forecast["operating_cash_flow"] + gst_cash
    closing_cash = forecast["ending_cash"] + gst_cash.cumsum()
    return pd.DataFrame({
        "net_income": forecast["net_income"],
        "da": forecast["da"],
        "working_capital": forecast["wc_cash_impact"],
        "payroll_unpaid": zero if payroll is None else payroll["cost"] - payroll["paid"],
        "income_tax_unpaid": forecast["tax"] - forecast["tax_paid"] if "tax_paid" in forecast else zero,
        "gst": gst_cash,
        "operating_cash_flow": operating,
        "capex": -forecast["capex"],
        "debt_repaid": -forecast["principal"],
        "change_in_cash": operating - forecast["capex"] - forecast["principal"],
        "opening_cash": closing_cash.shift(1, fill_value=opening_cash),
        "closing_cash": closing_cash,
    })


def _check_statements(
    forecast: pd.DataFrame, wc: pd.DataFrame, sheet: pd.DataFrame, cash: pd.DataFrame
) -> None:
    """Trace earnings and cash to the charges, even when the statements balance."""
    months = forecast.index.tolist()
    n = len(months)
    zeros = [0.0] * n
    revenue = forecast["revenue"].tolist()
    cogs = forecast["cogs"].tolist()
    opex = forecast["opex"].tolist()
    bad_debts = forecast["bad_debts"].tolist() if "bad_debts" in forecast else zeros
    payroll = forecast["payroll"].tolist() if "payroll" in forecast else zeros
    payroll_paid = forecast["payroll_paid"].tolist() if "payroll_paid" in forecast else zeros
    da = forecast["da"].tolist()
    interest = forecast["interest"].tolist()
    gross_profit = forecast["gross_profit"].tolist()
    ebitda = forecast["ebitda"].tolist()
    pretax_income = forecast["pretax_income"].tolist()
    tax = forecast["tax"].tolist()
    tax_paid = forecast["tax_paid"].tolist() if "tax_paid" in forecast else tax
    net_income = forecast["net_income"].tolist()
    capex = forecast["capex"].tolist()
    principal = forecast["principal"].tolist()

    d_ar = wc["d_ar"].tolist()
    d_ap = wc["d_ap"].tolist()
    d_inventory = wc["d_inventory"].tolist()

    operating_cf = cash["operating_cash_flow"].tolist()
    working_capital = cash["working_capital"].tolist()
    payroll_unpaid = cash["payroll_unpaid"].tolist()
    income_tax_unpaid = cash["income_tax_unpaid"].tolist()
    gst = cash["gst"].tolist()
    change_in_cash = cash["change_in_cash"].tolist()

    equity = sheet["equity"].tolist()
    sheet_cash = sheet["cash"].tolist()
    debt = sheet["debt"].tolist()
    fixed_assets = sheet["fixed_assets"].tolist()
    income_tax_payable = sheet["income_tax_payable"].tolist()

    equity_gap = cash_gap = 0.0
    for i, month in enumerate(months):
        nxt = i + 1
        gross = [revenue[i], -cogs[i]]
        trading = [*gross, -opex[i], -bad_debts[i]]
        cost = payroll[i]
        paid = tax_paid[i]
        profit = net_income[i]
        pretax = [*trading, -cost, -da[i], -interest[i]]
        check_gap([*gross, -gross_profit[i]], f"gross profit in {month}")
        check_gap([*trading, -cost, -ebitda[i]], f"EBITDA in {month}")
        check_gap([*pretax, -pretax_income[i]], f"pretax income in {month}")
        profit_gap = check_gap([*pretax, -tax[i], -profit], f"net income in {month}")
        equity_gap = check_gap(
            [equity[i], profit, -equity[nxt], equity_gap, profit_gap], f"equity in {month}"
        )
        operating = operating_cf[i]
        check_gap([profit, da[i], working_capital[i], payroll_unpaid[i],
                   income_tax_unpaid[i], gst[i], -operating], f"operating cash flow in {month}")
        operating_gap = check_gap(
            [*trading, -interest[i], -paid, -payroll_paid[i],
             -d_ar[i], d_ap[i], -d_inventory[i], gst[i], -operating],
            f"cash receipts and payments in {month}",
        )
        change = change_in_cash[i]
        change_gap = check_gap(
            [operating, -capex[i], -principal[i], -change], f"change in cash in {month}"
        )
        cash_gap = check_gap(
            [sheet_cash[i], change, -sheet_cash[nxt], cash_gap, operating_gap, change_gap],
            f"closing cash in {month}",
        )
        check_gap([debt[i], -principal[i], -debt[nxt]], f"debt movement in {month}")
        check_gap([fixed_assets[i], capex[i], -da[i], -fixed_assets[nxt]],
                  f"fixed asset movement in {month}")
        check_gap([income_tax_payable[i], income_tax_unpaid[i], -income_tax_payable[nxt]],
                  f"income tax liability in {month}")


def three_way_from_config(
    cfg: EntityConfig,
    *,
    gst: GstAssumptions | None = None,
    payroll: Sequence[SettlementEvent] = (),
) -> ThreeWayForecast:
    """Profit and loss, balance sheet and cash flow by month from one configuration.

    Raises ValueError when GST is combined with bad debts, when an opening GST
    balance has no `gst`, when D&A would take fixed assets below nil, when a
    statement total is not finite, when statement balances or flows fail to reconcile,
    or for any error `cashflow_from_config` raises.
    """
    cfg = _validated_snapshot(cfg)
    if gst is not None and cfg.working_capital.bad_debt_share:
        raise ValueError("GST on bad debts is not modelled: give gst or bad_debt_share, not both")
    if gst is None and cfg.opening_balances.gst_payable:
        raise ValueError("opening_balances.gst_payable needs gst: without it no BAS settles the balance")
    months = month_index(cfg.start_month, cfg.horizon_months)
    zero = pd.Series(0.0, index=months)
    opening = cfg.opening_balances
    costs, payroll_balances = _payroll_layer(payroll, months)
    forecast, wc, debt = _compose(cfg, costs)
    gst_part = _GstLayer(0.0, 0.0, zero, zero) if gst is None else _gst_layer(gst, forecast, wc, opening)

    cash_flow = _cash_flow(forecast, costs, gst_part.cash, opening.cash)
    closing_cash = cash_flow["closing_cash"]
    tax_unpaid = cash_flow["income_tax_unpaid"]

    fixed_assets = opening.fixed_assets + (forecast["capex"] - forecast["da"]).cumsum()
    short = fixed_assets[fixed_assets < -FLOW_TOLERANCE]
    if len(short):
        raise ValueError(f"D&A takes fixed assets below nil in {short.index[0]}: "
                         "set opening_balances.fixed_assets to the book value it depreciates")
    assets = {
        "cash": (opening.cash, closing_cash),
        "receivables": (opening.ar * (1 + gst_part.sales_rate), wc["ar"] * (1 + gst_part.sales_rate)),
        "inventory": (opening.inventory, wc["inventory"]),
        "fixed_assets": (opening.fixed_assets, fixed_assets),
    }
    liabilities = {
        "payables": (opening.ap * (1 + gst_part.purchases_rate), wc["ap"] * (1 + gst_part.purchases_rate)),
        "gst_payable": (opening.gst_payable, gst_part.payable),
        **payroll_balances,
        "income_tax_payable": (opening.income_tax_payable, opening.income_tax_payable + tax_unpaid.cumsum()),
        "debt": (sum(item.opening_balance for item in cfg.debt), debt["ending_debt"]),
    }
    sheet = _balance_sheet(assets, liabilities, forecast["net_income"])
    _require_finite_columns(cash_flow, cash_flow.columns)
    _check_statements(forecast, wc, sheet, cash_flow)

    pnl_columns = ["revenue", "cogs", "gross_profit", "opex", "bad_debts", "payroll", "ebitda",
                   "da", "interest", "pretax_income", "tax", "net_income"]
    profit_and_loss = forecast[[column for column in pnl_columns if column in forecast]]
    return ThreeWayForecast(profit_and_loss.copy(), sheet, cash_flow)
