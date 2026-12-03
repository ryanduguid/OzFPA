from __future__ import annotations

import math
from collections.abc import Iterable

import pandas as pd

from pyfpa.config._snapshot import _validated_snapshot
from pyfpa.config.schemas import EntityConfig
from pyfpa.models.cogs import cogs_from_config
from pyfpa.models.debt import debt_from_config
from pyfpa.models.opex import opex_from_config
from pyfpa.models.revenue import revenue_from_config
from pyfpa.models.working_capital import _reconcile, _working_capital
from pyfpa.models.working_capital import (
    working_capital_from_config as working_capital_from_config,
)


def _tax_series(pretax: pd.Series, opening_nol: float, tax_rate: float) -> pd.Series:
    """Apply tax_rate to positive pre-tax income after consuming NOL carryforward.

    In-period losses do not generate new NOL for future months; only the
    opening_nol passed in is consumed.
    """
    nol = opening_nol
    out = []
    for value in pretax:
        positive = max(0.0, value)
        used = min(nol, positive)
        nol -= used
        taxable = positive - used
        out.append(taxable * tax_rate)
    return pd.Series(out, index=pretax.index)


def _income_year_tax(pretax: pd.Series, opening_loss: float, tax_rate: float,
                     forecast_losses_deductible: bool | None) -> pd.Series:
    """Monthly movement in a provision of tax_rate on year-to-date pre-tax income.

    Each income year starts on 1 July with the tax loss then available, which
    shelters that year's income first. A year's unused loss carries forward; a
    loss made in a forecast year joins it only when forecast_losses_deductible
    is True, and when that is None the calculation stops as soon as such a loss
    would reduce a later year's tax.
    """
    out: list[float] = []
    available, unknown = opening_loss, 0.0
    to_date = provided = 0.0
    for period, value in pretax.items():
        if period.month == 7 and out:
            # Close the income year just ended.
            if to_date >= 0:
                available = max(0.0, available - to_date)
            elif forecast_losses_deductible:
                available += -to_date
            elif forecast_losses_deductible is None:
                unknown += -to_date
            if not math.isfinite(available) or not math.isfinite(unknown):
                raise ValueError(f"non-finite loss balance in {period}")
            to_date = provided = 0.0
        to_date += value
        if not math.isfinite(to_date):
            raise ValueError(f"non-finite income to date in {period}")
        # At a nil rate the loss cannot change any tax, so its deductibility is moot.
        if unknown and tax_rate and to_date > available:
            raise ValueError(
                f"a forecast tax loss of {unknown:,.2f} would reduce tax in the income year from {period}; "
                "set income_tax.forecast_losses_deductible (Division 165 of the ITAA 1997)")
        provision = tax_rate * max(0.0, to_date - available)
        out.append(provision - provided)
        provided = provision
    return pd.Series(out, index=pretax.index)


def _require_finite_columns(frame: pd.DataFrame, columns: Iterable[str]) -> None:
    for column in columns:
        if frame[column].isna().any() or not all(math.isfinite(value) for value in frame[column]):
            raise ValueError(f"{column} contains non-finite values")


def cashflow_from_config(cfg: EntityConfig) -> pd.DataFrame:
    """Compose the monthly forecast, raising ValueError for non-finite results."""
    return _compose(_validated_snapshot(cfg))[0]


def _tax_and_payments(cfg: EntityConfig, pretax: pd.Series) -> tuple[pd.Series, pd.Series | None]:
    """Tax expense by month and, with `income_tax`, the scheduled payments."""
    if cfg.income_tax is None:
        return _tax_series(pretax, cfg.opening_balances.nol, cfg.tax_rate), None
    tax = _income_year_tax(pretax, cfg.opening_balances.nol, cfg.tax_rate,
                           cfg.income_tax.forecast_losses_deductible)
    paid = pd.Series([cfg.income_tax.payments.get(str(p), 0.0) for p in pretax.index],
                     index=pretax.index, dtype=float)
    return tax, paid


def _insert_optional_columns(forecast: pd.DataFrame, columns: dict[str, tuple[str, int, pd.Series | None]]) -> None:
    """Insert each named column that has values, beside its anchor column."""
    for name, (anchor, offset, values) in columns.items():
        if values is not None:
            forecast.insert(list(forecast.columns).index(anchor) + offset, name, values)


def _compose(
    cfg: EntityConfig, payroll: pd.DataFrame | None = None
) -> tuple[pd.DataFrame, pd.DataFrame, pd.DataFrame]:
    """The forecast with the working-capital and debt frames it was built from.

    `payroll` holds an accrued `cost` and the `paid` cash by forecast month: the
    cost is an expense before EBITDA and operating cash adds back what is unpaid.
    """
    try:
        revenue = revenue_from_config(cfg)
    except OverflowError as exc:
        raise ValueError("revenue exceeds the supported numeric range") from exc
    cogs = cogs_from_config(cfg, revenue)
    opex = opex_from_config(cfg, revenue)
    wc, receipts = _working_capital(cfg, revenue, cogs)
    debt = debt_from_config(cfg)

    da = pd.Series(cfg.da_monthly, index=revenue.index, dtype=float)
    capex = pd.Series(cfg.capex_monthly, index=revenue.index, dtype=float)

    gross_profit = revenue["total"] - cogs["total"]
    ebitda = gross_profit - opex["total"]
    # Bad debts are a non-cash expense: working capital adds them back, so cash
    # stays the receipts. The pretax proxy takes them when recognised, earlier
    # than ITAA 1997 s 25-35 allows a deduction (on writing the debt off).
    bad_debts = wc["bad_debts"] if "bad_debts" in wc.columns else None
    if bad_debts is not None:
        ebitda = ebitda - bad_debts
    if payroll is not None:
        ebitda = ebitda - payroll["cost"]
    ebit = ebitda - da                 # D&A is a real (non-cash) expense in the P&L...
    pretax = ebit - debt["interest"]
    tax, tax_paid = _tax_and_payments(cfg, pretax)
    net_income = pretax - tax

    operating_cash_flow = net_income + da + wc["wc_cash_impact"]  # ...and added back here
    if tax_paid is not None:
        # The income-year provision is not cash: add it back and pay the schedule.
        operating_cash_flow = operating_cash_flow + tax - tax_paid
    if payroll is not None:
        operating_cash_flow = operating_cash_flow + payroll["cost"] - payroll["paid"]
    free_cash_flow = operating_cash_flow - capex
    change_in_cash = free_cash_flow - debt["principal"]
    ending_cash = change_in_cash.cumsum() + cfg.opening_balances.cash

    forecast = pd.DataFrame({
        "revenue": revenue["total"], "cogs": cogs["total"], "gross_profit": gross_profit,
        "opex": opex["total"], "ebitda": ebitda, "da": da, "interest": debt["interest"],
        "pretax_income": pretax, "tax": tax, "net_income": net_income,
        "wc_cash_impact": wc["wc_cash_impact"], "operating_cash_flow": operating_cash_flow,
        "capex": capex, "principal": debt["principal"], "free_cash_flow": free_cash_flow,
        "change_in_cash": change_in_cash, "ending_cash": ending_cash,
    }, index=revenue.index)
    _insert_optional_columns(forecast, {
        "bad_debts": ("opex", 1, bad_debts),
        "tax_paid": ("tax", 1, tax_paid),
        "payroll": ("ebitda", 0, None if payroll is None else payroll["cost"]),
        "payroll_paid": ("wc_cash_impact", 1, None if payroll is None else payroll["paid"]),
    })
    _require_finite_columns(forecast, forecast.columns)
    if receipts is not None:
        _check_scheduled_cash(forecast, wc, receipts, cfg.opening_balances.cash)
    return forecast, wc, debt


def _check_scheduled_cash(
    forecast: pd.DataFrame, wc: pd.DataFrame, receipts: pd.Series, opening: float
) -> None:
    """Cross-check the indirect forecast against collections and cash payments."""
    carry = 0.0
    for i, (period, row) in enumerate(forecast.iterrows()):
        # A small replenishment can round away when added to opening stock.
        purchases = (-wc["purchases"].iat[i],) if "purchases" in wc else (-row["cogs"], -wc["d_inventory"].iat[i])
        cash = (
            receipts.iat[i], *purchases, wc["d_ap"].iat[i],
            -row["opex"], -row["interest"], -row.get("tax_paid", row["tax"]), -row.get("payroll_paid", 0.0),
        )
        _reconcile((*cash, -row["operating_cash_flow"]), "operating cash", period)
        # Carry any sub-tolerance difference into the next month's check.
        carry = _reconcile(
            (*cash, opening, -row["capex"], -row["principal"], -row["ending_cash"], carry),
            "closing cash", period,
        )
        opening = row["ending_cash"]


def apply_receipt_delay(
    forecast: pd.DataFrame, month: str, to_month: str, amount: float
) -> pd.DataFrame:
    """Move one named receipt between two months and rebuild the cash rows.

    A receipt that slips is a working-capital timing event: ``wc_cash_impact``
    falls by ``amount`` in ``month`` and rises by ``amount`` in ``to_month``.
    The cash rows derived from it are rebuilt with the definitions above, and
    every P&L line is unchanged. The amount must be finite. A shift within one
    month returns an unchanged, independent copy of the forecast.
    Raise ValueError if a rebuilt cash column contains a non-finite result.
    """
    labels = [str(period) for period in forecast.index]
    if month not in labels:
        raise ValueError(f"month {month} is not a forecast period")
    if to_month not in labels:
        raise ValueError(f"to_month {to_month} is not a forecast period")
    if not math.isfinite(amount):
        raise ValueError("amount must be finite")
    if month == to_month:
        return forecast.copy()

    out = forecast.copy()
    opening_cash = float(out["ending_cash"].iloc[0] - out["change_in_cash"].iloc[0])
    wc = [float(value) for value in out["wc_cash_impact"]]
    for position, label in enumerate(labels):
        if label == month:
            wc[position] -= amount
        elif label == to_month:
            wc[position] += amount
    out["wc_cash_impact"] = pd.Series(wc, index=out.index)
    out["operating_cash_flow"] = out["net_income"] + out["da"] + out["wc_cash_impact"]
    if "tax_paid" in out.columns:
        out["operating_cash_flow"] = out["operating_cash_flow"] + out["tax"] - out["tax_paid"]
    out["free_cash_flow"] = out["operating_cash_flow"] - out["capex"]
    out["change_in_cash"] = out["free_cash_flow"] - out["principal"]
    out["ending_cash"] = out["change_in_cash"].cumsum() + opening_cash
    _require_finite_columns(out, (
        "wc_cash_impact", "operating_cash_flow", "free_cash_flow",
        "change_in_cash", "ending_cash",
    ))
    return out
