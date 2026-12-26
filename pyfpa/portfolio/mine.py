from __future__ import annotations

import statistics
from pathlib import Path
from typing import Any

from pydantic import BaseModel

from pyfpa.memory.corrections import load_corrections
from pyfpa.memory.workspace import Workspace
from pyfpa.portfolio.manifest import ClientRef, Portfolio, clients_of_type
from pyfpa.portfolio.recover import best_snapshot

MINEABLE_DRIVERS = [
    "working_capital.dso_days", "working_capital.dio_days", "working_capital.dpo_days",
    "tax_rate", "da_monthly", "capex_monthly",
]


class PriorCandidate(BaseModel):
    business_type: str
    driver: str
    value: float
    support: list[str]
    dispersion: float


class SkillCandidate(BaseModel):
    business_type: str
    name: str
    support: list[str]
    source: str


def _get_by_path(data: dict[str, Any], path: str) -> float | None:
    node = data
    for segment in path.split("."):
        if not isinstance(node, dict) or segment not in node:
            return None
        node = node[segment]
    try:
        return float(node) if isinstance(node, (int, float)) else None
    except OverflowError:
        return None


def _load_client_drivers(client: ClientRef) -> tuple[dict[str, Any], dict[str, float]] | None:
    """Return `(assumptions, applied_overrides)` for `client`, or None without a scored snapshot."""
    snap = best_snapshot(client.path)
    if snap is None:
        return None
    workspace = Workspace.open(client.path)
    overrides: dict[str, float] = {}
    for c in load_corrections(workspace.memory / "corrections"):
        if c.status == "applied" and c.type == "parametric" and c.override:
            overrides.setdefault(c.override.path, c.override.value)
    return snap.assumptions, overrides


def _driver_value(assumptions: dict[str, Any], overrides: dict[str, float], driver: str) -> float | None:
    return overrides[driver] if driver in overrides else _get_by_path(assumptions, driver)


def client_driver_value(client: ClientRef, driver: str) -> float | None:
    """The best-snapshot value for `driver`, overridden by an applied parametric
    correction on that exact path if one exists."""
    loaded = _load_client_drivers(client)
    if loaded is None:
        return None
    return _driver_value(loaded[0], loaded[1], driver)


def mine_priors(portfolio: Portfolio, business_type: str, *,
                min_support: int = 3, dispersion_max: float = 0.15) -> list[PriorCandidate]:
    """Drivers that cluster tightly (CoV <= dispersion_max) across >= min_support
    same-type clients become prior candidates at the median.

    Discovery only. A candidate is not promotable until a practitioner records a
    `PromotionApproval` for its digest; see `pyfpa.portfolio.approval`."""
    clients = clients_of_type(portfolio, business_type)
    loaded = [(c, ctx) for c in clients if (ctx := _load_client_drivers(c)) is not None]
    out: list[PriorCandidate] = []
    for driver in MINEABLE_DRIVERS:
        present = [
            (c, v)
            for c, (assumptions, overrides) in loaded
            if (v := _driver_value(assumptions, overrides, driver)) is not None
        ]
        if len(present) < min_support:
            continue
        values = [v for _, v in present]
        spread = statistics.pstdev(values)
        mean = statistics.fmean(values)
        # Coefficient of variation; a perfectly tight cluster (incl. unanimous zero,
        # where mean is 0) is the strongest possible signal → dispersion 0.
        cov = 0.0 if spread == 0 else (spread / abs(mean) if mean else float("inf"))
        if cov <= dispersion_max:
            out.append(PriorCandidate(
                business_type=business_type, driver=driver,
                value=statistics.median(values), support=[c.path for c, _ in present],
                dispersion=cov,
            ))
    return out


def find_recurring_skills(portfolio: Portfolio, business_type: str, *,
                          min_support: int = 3) -> list[SkillCandidate]:
    """Generated-skill directory names that recur across >= min_support same-type
    clients. (Structural corrections are an additional human signal the operator
    weighs in the skill, not a mechanical trigger here.)

    Discovery only. Recurrence is not permission: `promote_skill` refuses the
    candidate until a practitioner records a `PromotionApproval` for its digest
    that lists every file in the tree."""
    clients = clients_of_type(portfolio, business_type)
    by_name: dict[str, list[tuple[str, str]]] = {}
    for c in clients:
        generated = Workspace.open(c.path).generated_path("skills")
        if not generated.exists():
            continue
        for d in sorted(generated.iterdir()):
            if (d / "SKILL.md").exists():
                by_name.setdefault(d.name, []).append((c.path, str(d)))
    out: list[SkillCandidate] = []
    for name, refs in by_name.items():
        if len(refs) >= min_support:
            contents = {(Path(source) / "SKILL.md").read_bytes() for _, source in refs}
            if len(contents) != 1:
                raise ValueError(f"recurring skill name has different content: {name}")
            out.append(SkillCandidate(
                business_type=business_type, name=name,
                support=[p for p, _ in refs], source=refs[0][1],
            ))
    return out
