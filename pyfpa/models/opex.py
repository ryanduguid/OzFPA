from __future__ import annotations

import math

import pandas as pd

from pyfpa.config._snapshot import _validated_snapshot
from pyfpa.config.schemas import EntityConfig


def opex_from_config(cfg: EntityConfig, revenue_df: pd.DataFrame) -> pd.DataFrame:
    """Monthly opex per line + total. Fixed lines step by `escalation_rate`
    every 12 forecast months; variable lines scale with total revenue."""
    cfg = _validated_snapshot(cfg)
    idx = revenue_df.index
    cols: dict[str, pd.Series] = {}
    for line in cfg.opex:
        if line.kind == "fixed":
            if abs(line.escalation_rate) > 0.0:
                values: list[float] = []
                for i in range(len(idx)):
                    try:
                        factor = (1.0 + line.escalation_rate) ** (i // 12)
                    except OverflowError as exc:
                        raise ValueError(f"{line.name} escalation overflows finite range") from exc
                    amount = line.monthly_amount * factor
                    if not math.isfinite(amount):
                        raise ValueError(f"{line.name} escalation overflows finite range")
                    values.append(amount)
                cols[line.name] = pd.Series(values, index=idx, dtype="float64")
            else:
                cols[line.name] = pd.Series(line.monthly_amount, index=idx, dtype="float64")
        else:  # variable
            cols[line.name] = revenue_df["total"] * line.pct_of_revenue
    df = pd.DataFrame(cols, index=idx)
    return df.assign(total=df.sum(axis=1))
