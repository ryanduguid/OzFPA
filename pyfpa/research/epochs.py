from __future__ import annotations

import math
from pathlib import Path
from typing import Literal

import yaml
from pydantic import BaseModel, Field, FiniteFloat, model_validator

from pyfpa.memory.experiments import ExperimentCheck
from pyfpa.research.objective import ResearchObjective

EpochStatus = Literal["generated", "evaluated", "discarded", "proposed", "promoted"]

#: Per-metric improvement is clamped to this magnitude before weighting.
#: Per cent-of-champion improvement saturates at +/-100 per cent, so no single
#: near-zero-baseline metric can dominate the weighted objective.
#: With min_improvement >= 0 and this clamp, the objective is bounded in
#: [-1 - complexity_penalty, 1].
IMPROVEMENT_CLAMP = 1.0


class EpochEvaluation(BaseModel):
    champion_metrics: dict[str, FiniteFloat]
    challenger_metrics: dict[str, FiniteFloat]
    per_metric_improvement: dict[str, FiniteFloat]
    weighted_improvement: FiniteFloat
    complexity_cost: FiniteFloat
    champion_complexity: float | None = Field(default=None, ge=0, allow_inf_nan=False)
    challenger_complexity: float | None = Field(default=None, ge=0, allow_inf_nan=False)
    objective_gain: FiniteFloat
    hard_checks_passed: bool
    regression_guard_passed: bool = True
    promotion_eligible: bool


class ResearchEpoch(BaseModel):
    schema_version: int = 1
    epoch_id: str = Field(pattern=r"^[a-z0-9][a-z0-9._-]*$")
    created: str
    status: EpochStatus = "generated"
    hypothesis: str
    champion_id: str
    challenger_id: str
    memory_sources: list[str] = Field(default_factory=list)
    files_changed: list[str] = Field(default_factory=list)
    training_periods: list[str] = Field(default_factory=list)
    holdout_periods: list[str] = Field(default_factory=list)
    checks: list[ExperimentCheck] = Field(default_factory=list)
    evaluation: EpochEvaluation | None = None
    notes: str = ""

    @model_validator(mode="after")
    def _evaluation_matches_status(self) -> ResearchEpoch:
        names = [check.name for check in self.checks]
        if len(names) != len(set(names)):
            raise ValueError("check names must be unique")
        if self.status == "generated":
            return self
        if self.evaluation is None:
            raise ValueError(f"{self.status} epochs require an evaluation")
        if self.status in {"proposed", "promoted"} and not self.evaluation.promotion_eligible:
            raise ValueError("only promotion-eligible epochs may be proposed or promoted")
        if self.status in {"proposed", "promoted"}:
            training = {period.strip() for period in self.training_periods}
            holdout = {period.strip() for period in self.holdout_periods} - {""}
            if not holdout:
                raise ValueError("proposed or promoted epochs require a holdout period")
            if not training.isdisjoint(holdout):
                raise ValueError("training and holdout periods must not overlap")
        return self


def evaluate_challenger(
    objective: ResearchObjective,
    champion_metrics: dict[str, float],
    challenger_metrics: dict[str, float],
    checks: list[ExperimentCheck],
    *,
    champion_complexity: float = 0.0,
    challenger_complexity: float = 0.0,
) -> EpochEvaluation:
    """Compare a challenger to the champion under a company-specific objective."""
    objective = ResearchObjective.model_validate(objective.model_dump())
    missing = [
        metric.name
        for metric in objective.metrics
        if metric.name not in champion_metrics or metric.name not in challenger_metrics
    ]
    if missing:
        raise ValueError(f"missing objective metrics: {missing}")
    check_results = {check.name: check.result for check in checks}
    if len(check_results) != len(checks):
        raise ValueError("check names must be unique")
    missing_checks = [name for name in objective.hard_checks if name not in check_results]
    if missing_checks:
        raise ValueError(f"missing hard checks: {missing_checks}")

    total_weight = sum(metric.weight for metric in objective.metrics)
    weight_scale = 1.0
    if not math.isfinite(total_weight):
        # Preserve ordinary scores exactly; scale only an overflowing total.
        weight_scale = max(metric.weight for metric in objective.metrics)
        total_weight = sum(metric.weight / weight_scale for metric in objective.metrics)
    improvements: dict[str, float] = {}
    weighted = 0.0
    regression_guard_passed = True
    for metric in objective.metrics:
        champion = champion_metrics[metric.name]
        challenger = challenger_metrics[metric.name]
        if not (math.isfinite(champion) and math.isfinite(challenger)):
            raise ValueError(
                f"metric {metric.name!r} must be finite, got "
                f"champion={champion!r} challenger={challenger!r}"
            )
        if champion == 0:
            # A relative change is undefined at a zero baseline, so score the
            # bounded direction of the move: better is +1, worse is -1.
            change = challenger if metric.direction == "higher" else -challenger
            raw_improvement = 0.0 if change == 0 else (1.0 if change > 0 else -1.0)
        else:
            denominator = abs(champion)
            start, end = (champion, challenger) if metric.direction == "lower" else (challenger, champion)
            change = start - end
            if isinstance(change, float) and not math.isfinite(change):
                # Opposite signs can overflow the difference even when the ratio is finite.
                raw_improvement = start / denominator - end / denominator
            else:
                raw_improvement = change / denominator
        if not math.isfinite(raw_improvement):
            raise ValueError(f"metric {metric.name!r} improvement must be finite")
        # The guard inspects the RAW improvement: the clamp below bounds the
        # score, but must not launder a catastrophic single-metric regression
        # into a passable aggregate.
        if (
            objective.max_metric_regression is not None
            and raw_improvement < -objective.max_metric_regression
        ):
            regression_guard_passed = False
        improvement = max(-IMPROVEMENT_CLAMP, min(IMPROVEMENT_CLAMP, raw_improvement))
        improvements[metric.name] = improvement
        weighted += ((metric.weight / weight_scale) / total_weight) * improvement

    complexity_cost = objective.complexity_penalty * max(
        0.0, challenger_complexity - champion_complexity
    )
    objective_gain = weighted - complexity_cost
    hard_checks_passed = all(
        check_results[name] == "pass" for name in objective.hard_checks
    )
    return EpochEvaluation(
        champion_metrics=champion_metrics,
        challenger_metrics=challenger_metrics,
        per_metric_improvement=improvements,
        weighted_improvement=weighted,
        complexity_cost=complexity_cost,
        champion_complexity=champion_complexity,
        challenger_complexity=challenger_complexity,
        objective_gain=objective_gain,
        hard_checks_passed=hard_checks_passed,
        regression_guard_passed=regression_guard_passed,
        promotion_eligible=(
            hard_checks_passed
            and regression_guard_passed
            and objective_gain >= objective.min_improvement
        ),
    )


def save_epoch(
    epoch: ResearchEpoch,
    directory: str | Path,
    *,
    overwrite: bool = False,
) -> Path:
    epoch = ResearchEpoch.model_validate(epoch.model_dump())
    content = yaml.safe_dump(epoch.model_dump(), sort_keys=False)
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / f"{epoch.epoch_id}.epoch.yaml"
    with path.open("w" if overwrite else "x", encoding="utf-8") as output:
        output.write(content)
    return path


def load_epoch(path: str | Path) -> ResearchEpoch:
    path = Path(path)
    if not path.exists():
        raise FileNotFoundError(f"research epoch not found: {path}")
    return ResearchEpoch.model_validate(yaml.safe_load(path.read_text(encoding="utf-8")))


def load_epochs(directory: str | Path) -> list[ResearchEpoch]:
    directory = Path(directory)
    if not directory.exists():
        return []
    return [load_epoch(path) for path in sorted(directory.glob("*.epoch.yaml"))]
