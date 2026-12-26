from __future__ import annotations

import math

import numpy as np
import pandas as pd

from pyfpa._totals import FLOW_TOLERANCE, cash_sum
from pyfpa.au.calendar import require_iso
from pyfpa.config._snapshot import _validated_snapshot
from pyfpa.config.schemas import EntityConfig, WorkingCapitalConfig

_DAYS_PER_MONTH = 30.0


def _reconcile(terms: tuple[float, ...], flow: str, period: pd.Period) -> float:
    """Keep small cash differences when large accruals cancel."""
    gap = cash_sum(terms)
    if not math.isfinite(gap) or abs(gap) > FLOW_TOLERANCE:
        raise ValueError(f"{flow} mismatch with scheduled cash in {period}")
    return gap


def _refuse_impossible_flows(
    revenue: pd.Series, cogs: pd.Series, balances: pd.DataFrame, profile: pd.DataFrame | None
) -> None:
    """Raise if the balances imply a negative receipt, purchase or payment.

    A days-based balance tracks the month's own flow, so above 30 days a sharp
    rise in revenue or cost of sales, or a sharp fall in cost of sales against
    inventory days, moves the balance by more than the month's flow. A collection
    profile can also imply a negative receipt from opening receivables.
    """
    has_purchases = "purchases" in balances
    receipts = (revenue - balances["d_ar"]).to_numpy(dtype=float)
    purchases = (cogs + balances["d_inventory"]).to_numpy(dtype=float)
    d_ap = balances["d_ap"].to_numpy(dtype=float)
    payments = purchases - d_ap
    if profile is None and not has_purchases:
        bad = (
            (receipts < -FLOW_TOLERANCE)
            | (purchases < -FLOW_TOLERANCE)
            | (payments < -FLOW_TOLERANCE)
        )
        if bad.any():
            i = int(np.flatnonzero(bad)[0])
            period = balances.index[i]
            if receipts[i] < -FLOW_TOLERANCE:
                flow, amount = "customer receipts", receipts[i]
            elif purchases[i] < -FLOW_TOLERANCE:
                flow, amount = "purchases", purchases[i]
            else:
                flow, amount = "supplier payments", payments[i]
            raise ValueError(
                f"working capital implies negative {flow} of {amount:,.2f} in {period}: "
                "the days-based balance moved by more than the month's flow"
            )
        return

    bal_purchases = balances["purchases"].to_numpy(dtype=float) if has_purchases else None
    if bal_purchases is not None:
        payments = np.minimum(payments, bal_purchases - d_ap)
    rev_vals = revenue.to_numpy(dtype=float)
    cogs_vals = cogs.to_numpy(dtype=float)
    d_ar_vals = balances["d_ar"].to_numpy(dtype=float)
    d_inv_vals = balances["d_inventory"].to_numpy(dtype=float)
    prof_receipts = profile["receipts"].to_numpy(dtype=float) if profile is not None else None
    prof_bad_debts = profile["bad_debts"].to_numpy(dtype=float) if profile is not None else None
    for i, period in enumerate(balances.index):
        for flow, amount in (
            ("customer receipts", receipts[i]),
            ("purchases", purchases[i]),
            ("supplier payments", payments[i]),
        ):
            reason = "the days-based balance moved by more than the month's flow"
            if flow == "customer receipts" and prof_receipts is not None and prof_bad_debts is not None:
                scheduled = prof_receipts[i]
                # Net receivables fall for bad debts as well as collections.
                gap = _reconcile(
                    (rev_vals[i], -prof_bad_debts[i], -d_ar_vals[i], -scheduled),
                    "customer receipts", period,
                )
                amount = min(scheduled, scheduled + gap)
                reason = "check the opening receivables and their collection profile"
            if flow == "purchases" and bal_purchases is not None:
                _reconcile(
                    (cogs_vals[i], d_inv_vals[i], -bal_purchases[i]),
                    "purchases", period,
                )
            if amount < -FLOW_TOLERANCE:
                raise ValueError(
                    f"working capital implies negative {flow} of {amount:,.2f} in {period}: {reason}"
                )


def _profile_receivables(wc: WorkingCapitalConfig, revenue: pd.Series, opening_ar: float) -> pd.DataFrame:
    """Receipts, bad debts, write-offs and the receivables they leave, by month.

    Receipts are the profile's shares of each month's revenue plus the opening
    profile's shares of the opening balance; shares that fall after the last
    forecast month stay in receivables. `bad_debt_share` of each month's revenue
    is expensed that month and written off `write_off_after_months` later, when
    gross receivables and the allowance fall together with no cash. Opening
    receivables carry no allowance.
    """
    values = revenue.to_numpy(dtype=float)
    months = len(values)
    receipts = np.zeros(months)
    for lag, share in enumerate((wc.collection_profile or [])[:months]):
        receipts[lag:] += share * values[: months - lag]
    for month, share in enumerate((wc.opening_ar_collection_profile or [])[:months]):
        receipts[month] += share * opening_ar
    bad_debts = values * wc.bad_debt_share
    write_offs = np.zeros(months)
    lag = wc.write_off_after_months or 0
    if lag < months:
        write_offs[lag:] = bad_debts[: months - lag]
    gross = opening_ar + np.cumsum(values - receipts - write_offs)
    allowance = np.cumsum(bad_debts - write_offs)
    return pd.DataFrame(
        {"receipts": receipts, "bad_debts": bad_debts, "write_offs": write_offs,
         "gross_ar": gross, "allowance": allowance, "ar": gross - allowance},
        index=revenue.index,
    )


def _replenished_inventory(cogs: pd.Series, target: pd.Series, opening: float) -> tuple[pd.Series, pd.Series]:
    """Purchases and closing stock when purchases top stock up to the target but never fall below nil."""
    purchases, closing = [], []
    stock = opening
    for period, used, wanted in zip(cogs.index, cogs, target, strict=True):
        bought = max(0.0, wanted - stock + used)
        gap = cash_sum((wanted, -stock, used, -bought))
        stock = stock + bought - used
        # Surplus stock can carry forward only when nothing was bought.
        for delta in (gap, wanted - stock):
            if delta > FLOW_TOLERANCE or (bought > 0 and delta < -FLOW_TOLERANCE):
                raise ValueError(f"purchases miss the inventory target in {period}")
        purchases.append(bought)
        closing.append(stock)
    return pd.Series(purchases, index=cogs.index), pd.Series(closing, index=cogs.index)


def _dates(values: pd.Series, what: str) -> pd.Series:
    return pd.to_datetime(values.map(lambda value: require_iso(value, what) if isinstance(value, str) else value))


def collection_profile_from_history(invoices: pd.DataFrame, receipts: pd.DataFrame) -> list[float]:
    """A `collection_profile` measured from fully paid invoices.

    `invoices` has columns invoice, issued_on and amount; `receipts` has invoice,
    received_on and amount, one row per payment, so part payments count in the
    months they arrived. The share at lag k is the money received k calendar
    months after the month of issue, over everything invoiced. Pass the result as
    `WorkingCapitalConfig.collection_profile`, or state a profile instead; nothing
    derives one unless the caller does. Receipts show no bad debts, so with
    `bad_debt_share` scale the shares to add up to 1 less it.

    Refuses an invoice that is not paid to the cent, which would leave its unpaid
    part out. Leaving out open invoices still biases the profile towards fast
    payers, because the slow ones are the ones still open: use invoices issued
    long enough ago that the whole cohort has paid. Text dates must be ISO
    (YYYY-MM-DD), because pandas reads '01/08/2026' as 8 January.
    """
    paid = _paid_history(invoices, receipts)
    lags = paid["received"].dt.to_period("M").astype("int64") - paid["issued"].dt.to_period("M").astype("int64")
    # Over the money received, which matches the invoices to the cent, so the shares add up to 1.
    try:
        by_lag = paid["amount"].groupby(lags).agg(math.fsum)
        total = math.fsum(by_lag)
    except OverflowError as exc:
        raise ValueError("total receipts must be finite") from exc
    return [float(by_lag.get(lag, 0.0)) / total for lag in range(int(by_lag.index.max()) + 1)]


def _paid_to_cent(terms: list[float]) -> bool:
    if len(terms) == 1:
        return False
    balance = math.fsum(terms)
    magnitude = abs(balance)
    if magnitude < 0.005:
        return True
    if magnitude > 0.005:
        return False
    # On the boundary the residual decides whether the balance is strictly inside.
    return math.fsum([*terms, -balance]) * math.copysign(1.0, balance) < 0.0


def _paid_history(invoices: pd.DataFrame, receipts: pd.DataFrame) -> pd.DataFrame:
    """Each receipt's invoice, issue date, receipt date and amount, once the history passes
    `collection_profile_from_history`'s checks."""
    amount_of: dict[str, pd.Series] = {}
    for frame, name, date_column in ((invoices, "invoices", "issued_on"), (receipts, "receipts", "received_on")):
        missing = {"invoice", date_column, "amount"} - set(frame.columns)
        if missing:
            raise ValueError(f"{name} needs columns invoice, {date_column} and amount; missing {sorted(missing)}")
        if frame["invoice"].isna().any():
            raise ValueError(f"every {name} row needs an invoice ID")
        amounts = pd.to_numeric(frame["amount"], errors="coerce")
        if frame.empty or amounts.isna().any() or not (np.isfinite(amounts) & (amounts > 0)).all():
            raise ValueError(f"{name} must have rows, and each amount must be a finite number above 0")
        amount_of[name] = amounts.astype(float)
        if frame[date_column].isna().any():
            raise ValueError(f"every {name} row needs a {date_column} date")
    if invoices["invoice"].duplicated().any():
        raise ValueError("each invoice must appear once in invoices")
    issued = pd.Series(_dates(invoices["issued_on"], "issued_on").to_numpy(), index=invoices["invoice"])
    unknown = sorted(set(receipts["invoice"]) - set(issued.index), key=str)
    if unknown:
        raise ValueError(f"receipts name invoices that are not in invoices: {unknown}")
    received = _dates(receipts["received_on"], "received_on")
    issued_for_receipt = issued.loc[receipts["invoice"]].to_numpy()
    if (received.to_numpy() < issued_for_receipt).any():
        raise ValueError("a receipt is dated before its invoice was issued")
    # Include the invoice in the sum. Rounding receipts first can hide an overpayment.
    balances = {key: [-amount] for key, amount in zip(invoices["invoice"], amount_of["invoices"], strict=True)}
    for key, amount in zip(receipts["invoice"], amount_of["receipts"], strict=True):
        balances[key].append(amount)
    try:
        unpaid = [key for key, terms in balances.items() if not _paid_to_cent(terms)]
    except OverflowError as exc:
        raise ValueError("invoice balance must be finite") from exc
    if unpaid:
        raise ValueError(f"invoices not paid to the cent: {unpaid}; leave out invoices still open")
    return pd.DataFrame({"invoice": receipts["invoice"].to_numpy(), "issued": issued_for_receipt,
                         "received": received.to_numpy(), "amount": amount_of["receipts"].to_numpy()})


def working_capital_from_config(
    cfg: EntityConfig, revenue_df: pd.DataFrame, cogs_df: pd.DataFrame
) -> pd.DataFrame:
    """AR/AP/inventory balances and their cash impact (rising AR/inventory uses
    cash; rising AP frees cash). First-period delta is versus opening balances.

    Receivables follow `dso_days` or, when given, `collection_profile`.
    Opening balances are assumed to sit at the modelled steady state of the days
    models. If a supplied opening balance diverges from the day-count-implied
    balance, the full gap flows through month 1 as a one-time working-capital
    cash impact. Under a collection profile, opening receivables are collected by
    `opening_ar_collection_profile` instead. With `bad_debt_share`, `ar` is net of
    the bad-debt allowance and the frame adds receipts, bad_debts, write_offs,
    gross_ar and allowance. With `inventory_basis` "replenishment", purchases
    top stock up to the days target but never below nil, excess stock carries
    forward and the frame adds purchases.

    Raises ValueError when scheduled receipts fail to reconcile with the
    movement in net receivables or the balances imply negative customer receipts,
    purchases or supplier payments in any month, naming the first such month
    and flow.
    """
    return _working_capital(_validated_snapshot(cfg), revenue_df, cogs_df)[0]


def _working_capital(
    cfg: EntityConfig, revenue_df: pd.DataFrame, cogs_df: pd.DataFrame
) -> tuple[pd.DataFrame, pd.Series | None]:
    """Keep scheduled collections for the cash check without adding public columns."""
    idx = revenue_df.index
    wc = cfg.working_capital
    opening = cfg.opening_balances

    receivables = None
    if wc.collection_profile is not None:
        receivables = _profile_receivables(wc, revenue_df["total"], opening.ar)
        ar = receivables["ar"]
    else:
        assert wc.dso_days is not None  # The validated snapshot requires one receivables model.
        ar = revenue_df["total"] * (wc.dso_days / _DAYS_PER_MONTH)
    ap = cogs_df["total"] * (wc.dpo_days / _DAYS_PER_MONTH)
    inventory = cogs_df["total"] * (wc.dio_days / _DAYS_PER_MONTH)
    purchases = None
    if wc.inventory_basis == "replenishment":
        purchases, inventory = _replenished_inventory(cogs_df["total"], inventory, opening.inventory)

    df = pd.DataFrame({"ar": ar, "ap": ap, "inventory": inventory}, index=idx)
    df = df.assign(
        d_ar=df["ar"].diff().fillna(df["ar"] - opening.ar),
        d_ap=df["ap"].diff().fillna(df["ap"] - opening.ap),
        d_inventory=df["inventory"].diff().fillna(df["inventory"] - opening.inventory),
    )
    df = df.assign(
        wc_cash_impact=(-df["d_ar"] + df["d_ap"] - df["d_inventory"])
    )
    if receivables is not None and wc.bad_debt_share:
        df = df.join(receivables.drop(columns="ar"))
    if purchases is not None:
        df = df.assign(purchases=purchases)
    _refuse_impossible_flows(revenue_df["total"], cogs_df["total"], df, receivables)
    return df, None if receivables is None else receivables["receipts"]
