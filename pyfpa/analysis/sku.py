from __future__ import annotations

from math import isfinite

import pandas as pd
from pydantic import BaseModel, ConfigDict, Field

_COLUMNS = [
    "units", "revenue", "cogs", "gross_profit", "gross_margin",
    "revenue_share", "cumulative_revenue_pct",
]


class Sku(BaseModel):
    model_config = ConfigDict(allow_inf_nan=False)

    name: str
    units: float = Field(ge=0)       # annual units
    price: float = Field(ge=0)       # per-unit selling price
    unit_cost: float = Field(ge=0)   # per-unit COGS


def sku_profitability(skus: list[Sku]) -> pd.DataFrame:
    """Per-SKU economics sorted by revenue (desc), with revenue share and
    cumulative revenue % (Pareto). Index is the SKU name."""
    if not skus:
        return pd.DataFrame(columns=_COLUMNS)

    rows = []
    for s in skus:
        revenue = s.units * s.price
        cogs = s.units * s.unit_cost
        gross_profit = revenue - cogs
        rows.append({
            "sku": s.name,
            "units": s.units,
            "revenue": revenue,
            "cogs": cogs,
            "gross_profit": gross_profit,
            "gross_margin": (gross_profit / revenue) if revenue else 0.0,
        })

    df = pd.DataFrame(rows).set_index("sku")
    for column in df:
        if any(not isfinite(value) for value in df[column]):
            raise ValueError(f"{column} must be finite")
    df = df.sort_values("revenue", ascending=False, kind="stable")
    total_revenue = df["revenue"].sum()
    if not isfinite(total_revenue):
        raise ValueError("total revenue must be finite")
    share = df["revenue"] / total_revenue if total_revenue else df["revenue"] * 0.0
    return df.assign(
        revenue_share=share,
        cumulative_revenue_pct=share.cumsum(),
    )


def pareto_breakpoint(profitability_df: pd.DataFrame, threshold: float = 0.8) -> int:
    """Number of SKUs whose cumulative revenue first reaches `threshold` (the 80/20 count)."""
    cumulative = profitability_df["cumulative_revenue_pct"]
    for position, value in enumerate(cumulative, start=1):
        if value >= threshold:
            return position
    return len(profitability_df)
