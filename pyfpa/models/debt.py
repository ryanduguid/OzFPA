from __future__ import annotations

import numpy as np
import pandas as pd

from pyfpa.config._snapshot import _validated_snapshot
from pyfpa.config.schemas import EntityConfig
from pyfpa.models.periods import month_index


def debt_from_config(cfg: EntityConfig) -> pd.DataFrame:
    """Monthly interest, principal, and ending balance summed across all
    instruments. Term loans amortise by monthly_principal; LOCs are interest-only."""
    cfg = _validated_snapshot(cfg)
    idx = month_index(cfg.start_month, cfg.horizon_months)
    n = len(idx)
    interest = np.zeros(n, dtype=np.float64)
    principal = np.zeros(n, dtype=np.float64)
    ending = np.zeros(n, dtype=np.float64)
    k = np.arange(n, dtype=np.float64)

    for inst in cfg.debt:
        monthly_rate = inst.annual_rate / 12.0
        if inst.kind == "term_loan":
            bal_before = np.maximum(0.0, inst.opening_balance - k * inst.monthly_principal)
            month_principal = np.minimum(inst.monthly_principal, bal_before)
            bal_after = bal_before - month_principal
            interest += bal_before * monthly_rate
            principal += month_principal
            ending += bal_after
        else:
            interest += inst.opening_balance * monthly_rate
            ending += inst.opening_balance

    return pd.DataFrame(
        {"interest": interest, "principal": principal, "ending_debt": ending}, index=idx
    )
