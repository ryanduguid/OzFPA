# Modified to register typed command handlers directly.

from __future__ import annotations

import argparse
import json
from collections import Counter
from collections.abc import Callable, Sequence
from datetime import date
from pathlib import Path
from typing import TYPE_CHECKING

from pyfpa.cli_commands import learning, lineage, reporting
from pyfpa.cli_helpers import (
    Handler,
    JsonArgumentParser,
    _failure,
    _in_workspace,
    _parse_registry,
    _read_registry,
    _root,
    _success,
)

if TYPE_CHECKING:  # pragma: no cover
    from pyfpa.memory.inspection import InspectionResult
    from pyfpa.memory.intake import Intake
    from pyfpa.memory.workspace import Workspace
    from pyfpa.memory.workspace_writes import Directory

# Mirrors pyfpa.memory.entrypoints.EntrypointKind and pyfpa.memory.lineage.SourceKind
# without importing pydantic or pandas just to render CLI help.
_ENTRYPOINT_KINDS = ("forecast", "close", "cash", "research", "report", "connector", "custom")
_SOURCE_KINDS = (
    "local_file",
    "shared_folder",
    "accounting_system",
    "operating_system",
    "api",
    "public_filing",
    "manual",
)


def inspect_data_files(root: Path, *, max_files: int = 500) -> InspectionResult:
    from pyfpa.memory.inspection import inspect_data_files as _inspect_data_files

    return _inspect_data_files(root, max_files=max_files)


def _workspace_counts(workspace: Path) -> dict[str, int]:
    from pyfpa.memory.workspace import WORKSPACE_DIRS

    return {
        directory: sum(1 for path in (workspace / directory).glob("*") if path.is_file())
        for directory in WORKSPACE_DIRS
        if (workspace / directory).is_dir()
    }


def _read_workspace_intake(memory: Directory, path: Path) -> Intake:
    from pyfpa.memory.intake import _parse_intake

    try:
        contents = memory.read(path.name)
    except UnicodeDecodeError as exc:
        raise ValueError(f"invalid intake {path}: {exc}") from exc
    if contents is None:
        raise FileNotFoundError(f"intake not found: {path}")
    return _parse_intake(contents, path)


def command_init(args: argparse.Namespace) -> int:
    from pyfpa.memory.workspace import Workspace, _initialize

    opened = Workspace.open(args.path)
    root = opened.root
    business_name = args.business_name or root.name or "Company"
    workspace, created = _initialize(opened, business_name)
    with opened.open_memory() as memory:
        intake = _read_workspace_intake(memory, opened.intake_path)
    return _success(
        "init",
        root,
        {
            "workspace": str(workspace),
            "created": created,
            "business_name": intake.business_name,
            "next_command": f"python3 -m pyfpa.cli inspect-data {json.dumps(str(root))}",
        },
    )


def command_inspect_data(args: argparse.Namespace) -> int:
    root = _root(args.path)
    if not root.is_dir():
        return _failure("inspect-data", root, "path_not_found", "inspection path is not a directory")
    result = inspect_data_files(root, max_files=args.max_files)
    return _success(
        "inspect-data",
        root,
        {
            "files": result.files,
            "file_count": result.file_count,
            "category_counts": result.category_counts,
            "missing_priority_categories": result.missing_priority_categories,
            "truncated": result.truncated,
            "max_files": result.max_files,
            "writes_performed": False,
        },
    )


def command_status(args: argparse.Namespace) -> int:
    from pyfpa.memory.workspace import Workspace

    opened = Workspace.open(args.path)
    root = opened.root
    workspace = opened.memory
    if not opened.initialized:
        return _success(
            "status",
            root,
            {
                "initialized": False,
                "workspace": str(workspace),
                "next_command": f"python3 -m pyfpa.cli init {json.dumps(str(root))}",
            },
        )
    try:
        from pyfpa.memory.connectors import load_connector_manifests
        from pyfpa.memory.entrypoints import EntrypointRegistry
        from pyfpa.memory.intake import next_intake_questions
        from pyfpa.memory.lineage import MappingRegistry, SourceRegistry
        from pyfpa.research.registry import load_model_registry

        with opened.open_memory() as memory:
            intake = _read_workspace_intake(memory, opened.intake_path)
            registry = load_model_registry(workspace / "models" / "registry.yaml")
            entrypoints = _read_registry(memory, opened.entrypoint_registry_path, EntrypointRegistry)
            sources = _read_registry(memory, opened.source_registry_path, SourceRegistry)
            mappings = _read_registry(memory, opened.mapping_registry_path, MappingRegistry)
        connectors = load_connector_manifests(root)
    except Exception as exc:
        return _failure("status", root, "invalid_workspace", str(exc))
    facts_by_status = Counter(fact.status for fact in intake.facts)
    questions = next_intake_questions(intake)
    return _success(
        "status",
        root,
        {
            "initialized": True,
            "workspace": str(workspace),
            "business_name": intake.business_name,
            "intake_ready": not questions,
            "fact_count": len(intake.facts),
            "facts_by_status": facts_by_status,
            "next_question_count": len(questions),
            "next_question_topic": questions[0].topic if questions else None,
            "business_profile_exists": (workspace / "business-profile.md").exists(),
            "architecture_proposal_exists": (
                workspace / "decisions" / "initial-model-architecture.md"
            ).exists(),
            "champion": registry.champion.model_id if registry.champion else None,
            "challenger_count": len(registry.challengers),
            "promotion_count": len(registry.promotions),
            "entrypoint_count": len(entrypoints.entrypoints),
            "entrypoints": [item.name for item in entrypoints.entrypoints],
            "source_count": len(sources.sources),
            "mapping_count": len(mappings.mappings),
            "connector_count": len(connectors),
            "connectors": [item.name for item in connectors],
            "artifact_counts": _workspace_counts(workspace),
        },
    )


@_in_workspace("intake-next", "requesting intake questions")
def command_intake_next(args: argparse.Namespace, workspace: Workspace) -> int:
    from pyfpa.memory.intake import next_intake_questions

    root = workspace.root
    intake_path = workspace.intake_path
    try:
        with workspace.open_memory() as memory:
            intake = _read_workspace_intake(memory, intake_path)
        questions = next_intake_questions(intake, limit=args.limit)
    except Exception as exc:
        return _failure("intake-next", root, "invalid_intake", str(exc))
    return _success(
        "intake-next",
        root,
        {
            "business_name": intake.business_name,
            "intake_ready": not questions,
            "questions": [question.model_dump() for question in questions],
            "question_count": len(questions),
            "writes_performed": False,
        },
    )


@_in_workspace("intake-record", "recording intake facts")
def command_intake_record(args: argparse.Namespace, workspace: Workspace) -> int:
    from pyfpa.memory.intake import (
        _intake_text,
        next_intake_questions,
        record_intake_fact,
    )

    root = workspace.root
    intake_path = workspace.intake_path
    try:
        with workspace.registry_transaction() as memory:
            intake = record_intake_fact(
                _read_workspace_intake(memory, intake_path),
                key=args.key,
                answer=args.answer,
                source_type=args.source_type,
                sources=args.source,
                confidence=args.confidence,
                topic=args.topic,
                question=args.question,
            )
            fact = intake.facts[-1]
            questions = next_intake_questions(intake)
            memory.write(intake_path.name, _intake_text(intake), replace=True)
    except Exception as exc:
        return _failure("intake-record", root, "invalid_intake_fact", str(exc))
    return _success(
        "intake-record",
        root,
        {
            "fact": fact.model_dump(),
            "intake_ready": not questions,
            "next_question_count": len(questions),
            "next_question_topic": questions[0].topic if questions else None,
            "intake_path": str(intake_path),
        },
    )


def _command_from_json(value: str) -> list[str]:
    command = json.loads(value)
    if (
        not isinstance(command, list)
        or not command
        or any(not isinstance(item, str) for item in command)
    ):
        raise ValueError("--command-json must be a non-empty JSON array of strings")
    return command


@_in_workspace("entrypoint-register", "registering entrypoints")
def command_entrypoint_register(args: argparse.Namespace, workspace: Workspace) -> int:
    from pyfpa.io.loaders import dump_yaml
    from pyfpa.memory.entrypoints import (
        CompanyEntrypoint,
        EntrypointRegistry,
        register_entrypoint,
    )

    root = workspace.root
    registry_path = workspace.entrypoint_registry_path
    try:
        entrypoint = CompanyEntrypoint(
            name=args.name,
            kind=args.kind,
            description=args.description,
            command=_command_from_json(args.command_json),
            working_directory=args.working_directory,
            inputs=args.input,
            outputs=args.output,
        )
        with workspace.registry_transaction() as memory, memory.directory(registry_path.parent.name, create=True) as parent:
            registry = register_entrypoint(
                _parse_registry(parent.read(registry_path.name), EntrypointRegistry),
                entrypoint,
                overwrite=args.overwrite,
            )
            parent.write(registry_path.name, dump_yaml(registry.model_dump()), replace=True)
    except Exception as exc:
        return _failure(
            "entrypoint-register",
            root,
            "invalid_entrypoint",
            str(exc),
        )
    return _success(
        "entrypoint-register",
        root,
        {
            "entrypoint": entrypoint.model_dump(),
            "registry_path": str(registry_path),
            "entrypoint_count": len(registry.entrypoints),
        },
    )


@_in_workspace("entrypoint-list", "listing entrypoints")
def command_entrypoint_list(args: argparse.Namespace, workspace: Workspace) -> int:
    from pyfpa.memory.entrypoints import EntrypointRegistry

    root = workspace.root
    registry_path = workspace.entrypoint_registry_path
    try:
        with workspace.open_memory() as memory:
            registry = _read_registry(memory, registry_path, EntrypointRegistry)
    except Exception as exc:
        return _failure("entrypoint-list", root, "invalid_entrypoint_registry", str(exc))
    entrypoints = [
        item for item in registry.entrypoints
        if args.kind is None or item.kind == args.kind
    ]
    return _success(
        "entrypoint-list",
        root,
        {
            "entrypoints": [item.model_dump() for item in entrypoints],
            "entrypoint_count": len(entrypoints),
            "registry_path": str(registry_path),
            "writes_performed": False,
        },
    )


def command_doctor(args: argparse.Namespace) -> int:
    from pyfpa.memory.workspace import Workspace

    workspace = Workspace.open(args.path)
    root = workspace.root
    report = workspace.validate()
    payload = {
        "healthy": report.healthy,
        "checks": report.checks,
        "error_count": report.error_count,
        "warning_count": report.warning_count,
    }
    if not report.healthy:
        return _failure(
            "doctor",
            root,
            "diagnostic_failure",
            f"{report.error_count} diagnostic check(s) failed",
            data=payload,
        )
    return _success("doctor", root, payload)


type _Register = Callable[[str, Handler, str], JsonArgumentParser]


def _workspace_commands(add: _Register) -> None:
    cmd = add("init", command_init, "Initialize a company workspace")
    cmd.add_argument("--business-name")

    cmd = add("inspect-data", command_inspect_data, "Inventory likely financial and operating data files")
    cmd.add_argument("--max-files", type=int, default=500)

    add("status", command_status, "Report company workspace state")

    cmd = add("intake-next", command_intake_next, "Return the next related unresolved intake questions")
    cmd.add_argument("--limit", type=int, default=3)

    cmd = add("intake-record", command_intake_record, "Record one sourced intake fact")
    cmd.add_argument("--key", required=True)
    cmd.add_argument("--answer", required=True)
    cmd.add_argument("--source-type", required=True, choices=("user", "local_file", "external", "inference"))
    cmd.add_argument("--source", action="append", default=[])
    cmd.add_argument("--confidence", type=float)
    cmd.add_argument("--topic")
    cmd.add_argument("--question")

    cmd = add(
        "entrypoint-register", command_entrypoint_register,
        "Publish a generated company command for agent discovery",
    )
    cmd.add_argument("--name", required=True)
    cmd.add_argument("--kind", required=True, choices=_ENTRYPOINT_KINDS)
    cmd.add_argument("--description", required=True)
    cmd.add_argument("--command-json", required=True)
    cmd.add_argument("--working-directory", default=".")
    cmd.add_argument("--input", action="append", default=[])
    cmd.add_argument("--output", action="append", default=[])
    cmd.add_argument("--overwrite", action="store_true")

    cmd = add("entrypoint-list", command_entrypoint_list, "List generated company commands")
    cmd.add_argument("--kind", choices=_ENTRYPOINT_KINDS)


def _source_commands(add: _Register) -> None:
    cmd = add("source-register", lineage.command_source_register, "Register source provenance and coverage")
    cmd.add_argument("--source-id", required=True)
    cmd.add_argument("--kind", required=True, choices=_SOURCE_KINDS)
    cmd.add_argument("--location", required=True)
    cmd.add_argument("--entity", required=True)
    cmd.add_argument("--currency", required=True)
    cmd.add_argument("--period", action="append", default=[])
    cmd.add_argument("--extraction-method", required=True)
    cmd.add_argument("--refreshed-at", default="")
    cmd.add_argument("--notes", default="")
    cmd.add_argument("--overwrite", action="store_true")

    cmd = add("source-list", lineage.command_source_list, "List registered company data sources")
    cmd.add_argument("--kind", choices=_SOURCE_KINDS)

    cmd = add(
        "source-profile", lineage.command_source_profile,
        "Profile a CSV, TSV, or Excel source without writing",
    )
    cmd.add_argument("--file", required=True)

    cmd = add("mapping-register", lineage.command_mapping_register, "Register one exact source-to-model mapping")
    cmd.add_argument("--source-id", required=True)
    cmd.add_argument("--source-value", required=True)
    cmd.add_argument("--target", default="")
    cmd.add_argument("--status", choices=("mapped", "ignored"), default="mapped")
    cmd.add_argument("--rationale", default="")
    cmd.add_argument("--overwrite", action="store_true")

    cmd = add("mapping-list", lineage.command_mapping_list, "List exact source-to-model mappings")
    cmd.add_argument("--source-id")
    cmd.add_argument("--status", choices=("mapped", "ignored"))

    cmd = add(
        "reconcile-source", lineage.command_reconcile_source,
        "Reconcile a registered CSV source through exact mappings",
    )
    cmd.add_argument("--source-id", required=True)
    cmd.add_argument("--file")
    cmd.add_argument("--account-column", default="Account")
    cmd.add_argument("--amount-column", default="Amount")
    cmd.add_argument("--expected-json")
    cmd.add_argument(
        "--tolerance", type=float, default=0.0,
        help="Relative variance tolerance as a fraction, off by default; 0.01 means 1 percent",
    )
    cmd.add_argument(
        "--abs-tolerance", type=float, default=0.005,
        help="Absolute variance tolerance in currency units; the default 0.005 accepts only sub-cent differences; use 0.5 for whole-dollar controls",
    )
    cmd.add_argument("--allow-unmapped", action="store_true")
    cmd.add_argument(
        "--period-column",
        help="Read an unpivoted table, one row per account and month (YYYY-MM) in this column, and report each target's total by month; takes no --expected-json",
    )

    cmd = add(
        "connector-scaffold", lineage.command_connector_scaffold,
        "Generate a fixture-backed company connector bundle",
    )
    cmd.add_argument("--name", required=True)
    cmd.add_argument("--source-id", required=True)
    cmd.add_argument("--description", required=True)
    cmd.add_argument("--auth-method", choices=("none", "host_environment", "mcp"), required=True)
    cmd.add_argument("--fixture", required=True)
    cmd.add_argument("--account-column", default="Account")
    cmd.add_argument("--amount-column", default="Amount")
    cmd.add_argument("--overwrite", action="store_true")

    cmd = add("connector-list", lineage.command_connector_list, "List generated company connector contracts")
    cmd.add_argument("--source-id")

    cmd = add(
        "connector-validate", lineage.command_connector_validate,
        "Execute fixture mode and reconcile normalized connector output",
    )
    cmd.add_argument("--name", required=True)


def _report_commands(add: _Register) -> None:
    cmd = add(
        "model-export", reporting.command_model_export,
        "Generate a live-formula Excel workbook from an EntityConfig YAML",
    )
    cmd.add_argument("--config", required=True)
    cmd.add_argument("--out", required=True)
    cmd.add_argument("--overwrite", action="store_true", help="Replace an existing workbook")

    cmd = add(
        "cash13-from-export", reporting.command_cash13_from_export,
        "Derive a 13-week cash flow config YAML from balance sheet and aged receivables and payables exports",
    )
    cmd.add_argument("--balance-sheet", required=True)
    cmd.add_argument("--bank-account", action="append", required=True)
    cmd.add_argument("--window-start", type=date.fromisoformat, required=True)
    cmd.add_argument(
        "--balance-sheet-date", type=date.fromisoformat,
        help="The date a flat Code,Account,Amount balance sheet is as at; the report layout prints its own",
    )
    cmd.add_argument("--receivables")
    cmd.add_argument("--payables")
    cmd.add_argument(
        "--receivables-account", action="append",
        help="Control account code or name to compare with the aged receivables; repeat for more than one",
    )
    cmd.add_argument(
        "--payables-account", action="append",
        help="Control account code or name to compare with the aged payables; repeat for more than one",
    )
    cmd.add_argument("--bas-account", action="append")
    cmd.add_argument("--bas-cycle", choices=("quarterly", "monthly"), default="quarterly")
    cmd.add_argument("--lodgment-channel", choices=("original", "online", "agent"), default="original")
    cmd.add_argument("--december-agent-date", action="store_true", default=False)
    cmd.add_argument("--paygw-account", action="append")
    cmd.add_argument("--paygw-withholder", choices=("small", "medium"), default=None)
    cmd.add_argument("--deferred-bas-payer", action="store_true", default=False)
    cmd.add_argument("--payroll", help="YAML file containing a list of payroll schedules")
    cmd.add_argument("--loans", help="YAML file containing a list of loan repayment schedules")
    cmd.add_argument("--paid-invoices", help="CSV of historical paid invoices with due_on")
    cmd.add_argument("--paid-receipts", help="CSV of historical receipts for paid invoices")
    cmd.add_argument("--weeks", type=int, default=13)
    cmd.add_argument("--out", required=True)

    cmd = add(
        "cash13", reporting.command_cash13,
        "Write the 13-week cash flow workbook from a Cash13Config YAML, with an optional scenario compare",
    )
    cmd.add_argument("--config", required=True)
    cmd.add_argument("--out", required=True)
    cmd.add_argument("--scenarios", help="YAML with up to 8 named scenarios; adds a side-by-side Scenarios sheet")
    cmd.add_argument("--overwrite", action="store_true", help="Replace an existing workbook")

    cmd = add(
        "cash13-briefing", reporting.command_cash13_briefing,
        "Write a single-file HTML briefing of the 13-week cash flow from a Cash13Config YAML",
    )
    cmd.add_argument("--config", required=True)
    cmd.add_argument("--out", required=True, help="The .html file to write")
    cmd.add_argument("--title", default="13-week cash briefing")
    cmd.add_argument("--overwrite", action="store_true", help="Replace an existing briefing")

    cmd = add(
        "cash13-backtest", reporting.command_cash13_backtest,
        "Score predicted receipt timing against due dates at historical cutoffs from paid-history CSVs",
    )
    cmd.add_argument("--paid-invoices", required=True, help="CSV of historical paid invoices with due_on")
    cmd.add_argument("--paid-receipts", required=True, help="CSV of historical receipts for paid invoices")
    cmd.add_argument(
        "--as-of", type=date.fromisoformat, action="append", required=True,
        help="A historical cutoff date (YYYY-MM-DD); repeat for each snapshot",
    )
    cmd.add_argument("--weeks", type=int, default=13)

    add(
        "mcp-serve", reporting.command_mcp_serve,
        "Serve the 13-week cash flow and variance tools over stdio MCP, confined to the folder",
    )

    cmd = add(
        "model-assumptions", reporting.command_model_assumptions,
        "Review effective model assumptions and defaults as JSON",
    )
    cmd.add_argument("--config", required=True)
    cmd.add_argument("--previous-config")


def _learning_commands(add: _Register) -> None:
    add("doctor", command_doctor, "Validate workspace contracts")

    cmd = add(
        "correction-record", learning.command_correction_record,
        "Record one typed human correction into .fpa/corrections/",
    )
    cmd.add_argument("--slug", required=True)
    cmd.add_argument("--type", required=True, choices=("parametric", "structural", "context"))
    cmd.add_argument("--target", required=True)
    cmd.add_argument("--status", choices=("open", "applied", "superseded"), default="open")
    cmd.add_argument("--date", required=True)
    cmd.add_argument("--notes", default="")
    cmd.add_argument("--override-path")
    cmd.add_argument("--override-value", type=float)

    cmd = add("correction-list", learning.command_correction_list, "List recorded corrections")
    cmd.add_argument("--status", choices=("open", "applied", "superseded"))

    add(
        "scorecard-render", learning.command_scorecard_render,
        "Load all snapshots, render the scorecard, write .fpa/scorecard.md",
    )

    cmd = add("experiment-list", learning.command_experiment_list, "List experiment records from .fpa/experiments/")
    cmd.add_argument("--status", choices=("draft", "proposed", "accepted", "rejected", "reverted"))

    cmd = add(
        "context-pack", learning.command_context_pack,
        "Build a bounded task-relevant memory pack from .fpa/ for an agent",
    )
    cmd.add_argument("--task", required=True)
    cmd.add_argument("--category", action="append", default=[])
    cmd.add_argument("--limit", type=int, default=8)

    cmd = add(
        "onboarding-render", learning.command_onboarding_render,
        "Write business-profile.md and initial-model-architecture.md from intake",
    )
    cmd.add_argument("--proposal-summary", required=True)
    cmd.add_argument("--overwrite", action="store_true", help="Replace existing profile and architecture proposal")
    cmd.add_argument("--connector", action="append", default=[])
    cmd.add_argument("--model-component", action="append", default=[])
    cmd.add_argument("--generated-skill", action="append", default=[])
    cmd.add_argument("--risk", action="append", default=[])
    cmd.add_argument("--validation-check", action="append", default=[])


def build_parser() -> JsonArgumentParser:
    parser = JsonArgumentParser(
        prog="openfpa",
        description="Machine-oriented FP&A toolbelt for AI coding agents.",
    )
    subparsers = parser.add_subparsers(dest="command", required=True)
    common = JsonArgumentParser(add_help=False)
    common.add_argument("path", nargs="?", default=".")

    def add(name: str, handler: Handler, help_text: str) -> JsonArgumentParser:
        child = subparsers.add_parser(name, parents=[common], help=help_text)
        child.set_defaults(handler=handler)
        return child

    _workspace_commands(add)
    _source_commands(add)
    _report_commands(add)
    _learning_commands(add)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if getattr(args, "max_files", 1) < 1:
        parser.error("--max-files must be at least 1")
    if getattr(args, "limit", 1) < 1:
        parser.error("--limit must be at least 1")
    if getattr(args, "tolerance", 0.0) < 0:
        parser.error("--tolerance must be non-negative")
    if getattr(args, "abs_tolerance", 0.0) < 0:
        parser.error("--abs-tolerance must be non-negative")
    handler: Handler = args.handler
    try:
        return handler(args)
    except Exception as exc:
        root = _root(getattr(args, "path", "."))
        return _failure(args.command, root, "unexpected_error", str(exc))


if __name__ == "__main__":
    raise SystemExit(main())
