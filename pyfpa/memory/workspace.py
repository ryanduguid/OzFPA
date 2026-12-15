from __future__ import annotations

import os
import stat
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Literal

import yaml

from pyfpa.memory.intake import Intake, _intake_text
from pyfpa.memory.workspace_writes import Directory, open_directory

if TYPE_CHECKING:
    from pyfpa.memory.diagnostics import WorkspaceReport

WORKSPACE_DIRS = (
    "sources",
    "mappings",
    "corrections",
    "forecasts",
    "experiments",
    "decisions",
    "models",
    "research",
)

GeneratedNamespace = Literal["connectors", "models", "skills", "agents"]
_GENERATED_NAMESPACES: tuple[GeneratedNamespace, ...] = (
    "connectors",
    "models",
    "skills",
    "agents",
)
_FILE_ATTRIBUTE_REPARSE_POINT = 0x400


def _lstat(path: Path) -> os.stat_result | None:
    try:
        return path.lstat()
    except FileNotFoundError:
        return None


def _is_link_or_reparse(path_stat: os.stat_result) -> bool:
    return stat.S_ISLNK(path_stat.st_mode) or bool(
        getattr(path_stat, "st_file_attributes", 0)
        & _FILE_ATTRIBUTE_REPARSE_POINT
    )


@dataclass(frozen=True, slots=True)
class Workspace:
    """Canonical locations and read-only lifecycle facts for one company."""

    root: Path

    def __post_init__(self) -> None:
        object.__setattr__(self, "root", Path(self.root).expanduser().resolve())

    @classmethod
    def open(cls, company_root: str | Path) -> Workspace:
        return cls(Path(company_root))

    @property
    def memory(self) -> Path:
        return self.root / ".fpa"

    @property
    def intake_path(self) -> Path:
        return self.memory / "intake.md"

    @property
    def source_registry_path(self) -> Path:
        return self.memory / "sources" / "registry.yaml"

    @property
    def mapping_registry_path(self) -> Path:
        return self.memory / "mappings" / "registry.yaml"

    @property
    def entrypoint_registry_path(self) -> Path:
        return self.memory / "models" / "entrypoints.yaml"

    @property
    def initialized(self) -> bool:
        return self.memory.is_dir()

    def is_ready(self) -> bool:
        if not self.initialized or not self.intake_path.is_file():
            return False
        from pyfpa.memory.intake import intake_ready, load_intake

        return intake_ready(load_intake(self.intake_path))

    def generated_path(self, namespace: GeneratedNamespace) -> Path:
        if namespace not in _GENERATED_NAMESPACES:
            raise ValueError(f"unknown generated namespace: {namespace}")
        return self.root / namespace / "generated"

    def require_root(self) -> Workspace:
        if not self.root.is_dir():
            raise NotADirectoryError(
                f"company root is not a directory: {self.root}"
            )
        return self

    def assert_safe_existing_chain(self, target: str | Path) -> None:
        target = Path(target)
        try:
            relative = target.relative_to(self.root)
        except ValueError as error:
            raise ValueError(
                f"connector path escapes company root: {target}"
            ) from error

        current = self.root
        for part in relative.parts:
            current /= part
            current_stat = _lstat(current)
            if current_stat is None:
                break
            if _is_link_or_reparse(current_stat):
                raise ValueError(
                    "connector workspace paths must not contain symlinks or "
                    f"reparse points: {current}"
                )
            if current != target and not stat.S_ISDIR(current_stat.st_mode):
                raise NotADirectoryError(
                    "connector workspace ancestor is not a directory: "
                    f"{current}"
                )

    def validate(self) -> WorkspaceReport:
        from pyfpa.memory.diagnostics import _validate_workspace

        return _validate_workspace(self)

    @contextmanager
    def open_memory(self) -> Iterator[Directory]:
        """Hold the company memory directory for file access."""
        with open_directory(self.root) as company, company.directory(self.memory.name) as memory:
            yield memory

    @contextmanager
    def registry_transaction(self) -> Iterator[Directory]:
        """Hold company memory and serialise a workspace read, update and write."""
        with self.open_memory() as memory, memory.transaction():
            yield memory


def _seed_source_registry(business_name: str) -> str:
    from pyfpa.memory.lineage import SourceRegistry

    return yaml.safe_dump(SourceRegistry().model_dump(), sort_keys=False)


def _seed_mapping_registry(business_name: str) -> str:
    from pyfpa.memory.lineage import MappingRegistry

    return yaml.safe_dump(MappingRegistry().model_dump(), sort_keys=False)


def _seed_research_objective(business_name: str) -> str:
    from pyfpa.research.objective import (
        MetricObjective,
        ResearchObjective,
    )

    return yaml.safe_dump(
        ResearchObjective(
            metrics=[
                MetricObjective(name="ending_cash_error", weight=0.4),
                MetricObjective(name="ebitda_error", weight=0.3),
                MetricObjective(name="revenue_error", weight=0.2),
                MetricObjective(name="gross_margin_error", weight=0.1),
            ],
            hard_checks=[
                "source reconciliation",
                "accounting invariants",
                "holdout separation",
            ],
            min_improvement=0.02,
            complexity_penalty=0.01,
        ).model_dump(),
        sort_keys=False,
    )


def _seed_model_registry(business_name: str) -> str:
    from pyfpa.research.registry import ModelRegistry

    return yaml.safe_dump(ModelRegistry().model_dump(), sort_keys=False)


def _seed_entrypoints(business_name: str) -> str:
    from pyfpa.memory.entrypoints import EntrypointRegistry

    return yaml.safe_dump(EntrypointRegistry().model_dump(), sort_keys=False)


def _seed_intake(business_name: str) -> str:
    return _intake_text(Intake(business_name=business_name))


def _seed_profile(business_name: str) -> str:
    from pyfpa.memory.onboarding import render_business_profile

    return render_business_profile(Intake(business_name=business_name))


def _seed_scorecard(business_name: str) -> str:
    return "# Forecast Scorecard\n"


def _seed_learnings(business_name: str) -> str:
    return "# Learnings\n"


def _seed_memory_index(business_name: str) -> str:
    return (
        f"# {business_name} FP&A Memory\n\n"
        "- `intake.md`: onboarding facts, evidence, confidence, and open questions\n"
        "- `business-profile.md`: durable business context derived from intake\n"
        "- `sources/`: source inventory and data provenance\n"
        "- `mappings/`: account and operational-data mappings\n"
        "- `corrections/`: typed human corrections recorded by fpa-capture-correction, applied via pyfpa.apply_corrections\n"
        "- `forecasts/`: immutable forecast snapshots and their scores, written by pyfpa.backtest\n"
        "- `scorecard.md`: rendered forecast track record across all scored periods\n"
        "- `learnings.md`: accepted model changes with evidence and backtest delta\n"
        "- `experiments/`: model hypotheses, evidence, checks, and ratification decisions\n"
        "- `decisions/`: material CFO decisions and approvals\n"
        "- `models/`: champion/challenger history and generated entrypoints\n"
        "- `research/`: immutable autonomous research epochs\n"
        "- `../connectors/generated/`: fixture-tested company data access\n"
    )


# Files seeded on first run, in creation order.
_SEED_FILES: tuple[tuple[str, Callable[[str], str]], ...] = (
    ("sources/registry.yaml", _seed_source_registry),
    ("mappings/registry.yaml", _seed_mapping_registry),
    ("research/objective.yaml", _seed_research_objective),
    ("models/registry.yaml", _seed_model_registry),
    ("models/entrypoints.yaml", _seed_entrypoints),
    ("intake.md", _seed_intake),
    ("business-profile.md", _seed_profile),
    ("scorecard.md", _seed_scorecard),
    ("learnings.md", _seed_learnings),
    ("MEMORY.md", _seed_memory_index),
)


def initialize_workspace(
    company_root: str | Path,
    *,
    business_name: str = "Company",
) -> Path:
    """Create a company `.fpa` workspace without overwriting existing memory."""
    return _initialize(Workspace.open(company_root), business_name)[0]


def _initialize(opened: Workspace, business_name: str) -> tuple[Path, bool]:
    opened.assert_safe_existing_chain(opened.memory)
    opened.root.mkdir(parents=True, exist_ok=True)
    with open_directory(opened.root) as company:
        created = company.mkdir(opened.memory.name)
        with company.directory(opened.memory.name) as memory, memory.transaction():
            for name in WORKSPACE_DIRS:
                with memory.directory(name, create=True):
                    pass
            for namespace in _GENERATED_NAMESPACES:
                with company.directory(namespace, create=True) as generated:
                    with generated.directory("generated", create=True):
                        pass
            for relative, seed in _SEED_FILES:
                folder, _, leaf = relative.rpartition("/")
                if folder:
                    with memory.directory(folder) as parent:
                        parent.write(leaf, seed(business_name))
                else:
                    memory.write(leaf, seed(business_name))
    return opened.memory, created
