from __future__ import annotations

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
    interest = [0.0] * n
    principal = [0.0] * n
    ending = [0.0] * n

    for inst in cfg.debt:
        balance = inst.opening_balance
        monthly_rate = inst.annual_rate / 12.0
        if inst.kind == "term_loan":
            mp = inst.monthly_principal
            for i in range(n):
                month_interest = balance * monthly_rate
                month_principal = mp if mp < balance else balance
                balance -= month_principal
                interest[i] += month_interest
                principal[i] += month_principal
                ending[i] += balance
        else:
            month_interest = balance * monthly_rate
            for i in range(n):
                interest[i] += month_interest
                ending[i] += balance

    return pd.DataFrame(
        {"interest": interest, "principal": principal, "ending_debt": ending}, index=idx
    )
