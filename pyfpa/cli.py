from __future__ import annotations

import json
from collections import Counter
from collections.abc import Callable, Sequence
from datetime import date
from importlib import import_module
from pathlib import Path
from typing import TYPE_CHECKING, Any, cast

from pyfpa.cli_helpers import (
    JsonArgumentParser,
    _failure,
    _parse_registry,
    _read_registry,
    _require_initialized,
    _root,
    _success,
)

if TYPE_CHECKING:  # pragma: no cover
    from pyfpa.memory.intake import Intake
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


def _lazy_handler(module: str, name: str) -> Callable[[Any], int]:
    def _run(args: Any) -> int:
        handler = cast("Callable[[Any], int]", getattr(import_module(module), name))
        return handler(args)

    return _run


def inspect_data_files(root: Path, *, max_files: int = 500) -> Any:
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


def command_init(args: Any) -> int:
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


def command_inspect_data(args: Any) -> int:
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


def command_status(args: Any) -> int:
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


def command_intake_next(args: Any) -> int:
    from pyfpa.memory.intake import next_intake_questions
    from pyfpa.memory.workspace import Workspace

    workspace = Workspace.open(args.path)
    root = workspace.root
    intake_path = workspace.intake_path
    if (failure := _require_initialized("intake-next", args, "requesting intake questions")) is not None:
        return failure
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


def command_intake_record(args: Any) -> int:
    from pyfpa.memory.intake import (
        _intake_text,
        next_intake_questions,
        record_intake_fact,
    )
    from pyfpa.memory.workspace import Workspace

    workspace = Workspace.open(args.path)
    root = workspace.root
    intake_path = workspace.intake_path
    if (failure := _require_initialized("intake-record", args, "recording intake facts")) is not None:
        return failure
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


def command_entrypoint_register(args: Any) -> int:
    from pyfpa.io.loaders import dump_yaml
    from pyfpa.memory.entrypoints import (
        CompanyEntrypoint,
        EntrypointRegistry,
        register_entrypoint,
    )
    from pyfpa.memory.workspace import Workspace

    workspace = Workspace.open(args.path)
    root = workspace.root
    registry_path = workspace.entrypoint_registry_path
    if (failure := _require_initialized("entrypoint-register", args, "registering entrypoints")) is not None:
        return failure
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


def command_entrypoint_list(args: Any) -> int:
    from pyfpa.memory.entrypoints import EntrypointRegistry
    from pyfpa.memory.workspace import Workspace

    workspace = Workspace.open(args.path)
    root = workspace.root
    registry_path = workspace.entrypoint_registry_path
    if (failure := _require_initialized("entrypoint-list", args, "listing entrypoints")) is not None:
        return failure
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


def command_doctor(args: Any) -> int:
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


def build_parser() -> JsonArgumentParser:
    parser = JsonArgumentParser(
        prog="openfpa",
        description="Machine-oriented FP&A toolbelt for AI coding agents.",
    )
    subparsers = parser.add_subparsers(dest="command", required=True)
    common = JsonArgumentParser(add_help=False)
    common.add_argument("path", nargs="?", default=".")

    init_parser = subparsers.add_parser("init", parents=[common], help="Initialize a company workspace")
    init_parser.add_argument("--business-name")
    init_parser.set_defaults(handler=command_init)

    inspect_parser = subparsers.add_parser(
        "inspect-data",
        parents=[common],
        help="Inventory likely financial and operating data files",
    )
    inspect_parser.add_argument("--max-files", type=int, default=500)
    inspect_parser.set_defaults(handler=command_inspect_data)

    status_parser = subparsers.add_parser("status", parents=[common], help="Report company workspace state")
    status_parser.set_defaults(handler=command_status)

    intake_parser = subparsers.add_parser(
        "intake-next",
        parents=[common],
        help="Return the next related unresolved intake questions",
    )
    intake_parser.add_argument("--limit", type=int, default=3)
    intake_parser.set_defaults(handler=command_intake_next)

    record_parser = subparsers.add_parser(
        "intake-record",
        parents=[common],
        help="Record one sourced intake fact",
    )
    record_parser.add_argument("--key", required=True)
    record_parser.add_argument("--answer", required=True)
    record_parser.add_argument(
        "--source-type",
        required=True,
        choices=("user", "local_file", "external", "inference"),
    )
    record_parser.add_argument("--source", action="append", default=[])
    record_parser.add_argument("--confidence", type=float)
    record_parser.add_argument("--topic")
    record_parser.add_argument("--question")
    record_parser.set_defaults(handler=command_intake_record)

    register_parser = subparsers.add_parser(
        "entrypoint-register",
        parents=[common],
        help="Publish a generated company command for agent discovery",
    )
    register_parser.add_argument("--name", required=True)
    register_parser.add_argument(
        "--kind",
        required=True,
        choices=_ENTRYPOINT_KINDS,
    )
    register_parser.add_argument("--description", required=True)
    register_parser.add_argument("--command-json", required=True)
    register_parser.add_argument("--working-directory", default=".")
    register_parser.add_argument("--input", action="append", default=[])
    register_parser.add_argument("--output", action="append", default=[])
    register_parser.add_argument("--overwrite", action="store_true")
    register_parser.set_defaults(handler=command_entrypoint_register)

    list_parser = subparsers.add_parser(
        "entrypoint-list",
        parents=[common],
        help="List generated company commands",
    )
    list_parser.add_argument(
        "--kind",
        choices=_ENTRYPOINT_KINDS,
    )
    list_parser.set_defaults(handler=command_entrypoint_list)

    source_register_parser = subparsers.add_parser(
        "source-register",
        parents=[common],
        help="Register source provenance and coverage",
    )
    source_register_parser.add_argument("--source-id", required=True)
    source_register_parser.add_argument(
        "--kind",
        required=True,
        choices=_SOURCE_KINDS,
    )
    source_register_parser.add_argument("--location", required=True)
    source_register_parser.add_argument("--entity", required=True)
    source_register_parser.add_argument("--currency", required=True)
    source_register_parser.add_argument("--period", action="append", default=[])
    source_register_parser.add_argument("--extraction-method", required=True)
    source_register_parser.add_argument("--refreshed-at", default="")
    source_register_parser.add_argument("--notes", default="")
    source_register_parser.add_argument("--overwrite", action="store_true")
    source_register_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.lineage", "command_source_register")
    )

    source_list_parser = subparsers.add_parser(
        "source-list",
        parents=[common],
        help="List registered company data sources",
    )
    source_list_parser.add_argument(
        "--kind",
        choices=_SOURCE_KINDS,
    )
    source_list_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.lineage", "command_source_list")
    )

    profile_parser = subparsers.add_parser(
        "source-profile",
        parents=[common],
        help="Profile a CSV, TSV, or Excel source without writing",
    )
    profile_parser.add_argument("--file", required=True)
    profile_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.lineage", "command_source_profile")
    )

    mapping_register_parser = subparsers.add_parser(
        "mapping-register",
        parents=[common],
        help="Register one exact source-to-model mapping",
    )
    mapping_register_parser.add_argument("--source-id", required=True)
    mapping_register_parser.add_argument("--source-value", required=True)
    mapping_register_parser.add_argument("--target", default="")
    mapping_register_parser.add_argument(
        "--status", choices=("mapped", "ignored"), default="mapped"
    )
    mapping_register_parser.add_argument("--rationale", default="")
    mapping_register_parser.add_argument("--overwrite", action="store_true")
    mapping_register_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.lineage", "command_mapping_register")
    )

    mapping_list_parser = subparsers.add_parser(
        "mapping-list",
        parents=[common],
        help="List exact source-to-model mappings",
    )
    mapping_list_parser.add_argument("--source-id")
    mapping_list_parser.add_argument("--status", choices=("mapped", "ignored"))
    mapping_list_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.lineage", "command_mapping_list")
    )

    reconcile_parser = subparsers.add_parser(
        "reconcile-source",
        parents=[common],
        help="Reconcile a registered CSV source through exact mappings",
    )
    reconcile_parser.add_argument("--source-id", required=True)
    reconcile_parser.add_argument("--file")
    reconcile_parser.add_argument("--account-column", default="Account")
    reconcile_parser.add_argument("--amount-column", default="Amount")
    reconcile_parser.add_argument("--expected-json")
    reconcile_parser.add_argument("--tolerance", type=float, default=0.0, help="Relative variance tolerance as a fraction, off by default; 0.01 means 1 percent")
    reconcile_parser.add_argument("--abs-tolerance", type=float, default=0.005, help="Absolute variance tolerance in currency units; the default 0.005 accepts only sub-cent differences; use 0.5 for whole-dollar controls")
    reconcile_parser.add_argument("--allow-unmapped", action="store_true")
    reconcile_parser.add_argument("--period-column", help="Read an unpivoted table, one row per account and month (YYYY-MM) in this column, and report each target's total by month; takes no --expected-json")
    reconcile_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.lineage", "command_reconcile_source")
    )

    connector_scaffold_parser = subparsers.add_parser(
        "connector-scaffold",
        parents=[common],
        help="Generate a fixture-backed company connector bundle",
    )
    connector_scaffold_parser.add_argument("--name", required=True)
    connector_scaffold_parser.add_argument("--source-id", required=True)
    connector_scaffold_parser.add_argument("--description", required=True)
    connector_scaffold_parser.add_argument(
        "--auth-method",
        choices=("none", "host_environment", "mcp"),
        required=True,
    )
    connector_scaffold_parser.add_argument("--fixture", required=True)
    connector_scaffold_parser.add_argument("--account-column", default="Account")
    connector_scaffold_parser.add_argument("--amount-column", default="Amount")
    connector_scaffold_parser.add_argument("--overwrite", action="store_true")
    connector_scaffold_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.lineage", "command_connector_scaffold")
    )

    connector_list_parser = subparsers.add_parser(
        "connector-list",
        parents=[common],
        help="List generated company connector contracts",
    )
    connector_list_parser.add_argument("--source-id")
    connector_list_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.lineage", "command_connector_list")
    )

    connector_validate_parser = subparsers.add_parser(
        "connector-validate",
        parents=[common],
        help="Execute fixture mode and reconcile normalized connector output",
    )
    connector_validate_parser.add_argument("--name", required=True)
    connector_validate_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.lineage", "command_connector_validate")
    )

    model_export_parser = subparsers.add_parser(
        "model-export",
        parents=[common],
        help="Generate a live-formula Excel workbook from an EntityConfig YAML",
    )
    model_export_parser.add_argument("--config", required=True)
    model_export_parser.add_argument("--out", required=True)
    model_export_parser.add_argument("--overwrite", action="store_true", help="Replace an existing workbook")
    model_export_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.reporting", "command_model_export")
    )

    cash13_export_parser = subparsers.add_parser(
        "cash13-from-export",
        parents=[common],
        help="Derive a 13-week cash flow config YAML from balance sheet and aged receivables and payables exports",
    )
    cash13_export_parser.add_argument("--balance-sheet", required=True)
    cash13_export_parser.add_argument("--bank-account", action="append", required=True)
    cash13_export_parser.add_argument("--window-start", type=date.fromisoformat, required=True)
    cash13_export_parser.add_argument(
        "--balance-sheet-date", type=date.fromisoformat,
        help="The date a flat Code,Account,Amount balance sheet is as at; the report layout prints its own",
    )
    cash13_export_parser.add_argument("--receivables")
    cash13_export_parser.add_argument("--payables")
    cash13_export_parser.add_argument(
        "--receivables-account", action="append",
        help="Control account code or name to compare with the aged receivables; repeat for more than one")
    cash13_export_parser.add_argument(
        "--payables-account", action="append",
        help="Control account code or name to compare with the aged payables; repeat for more than one")
    cash13_export_parser.add_argument("--bas-account", action="append")
    cash13_export_parser.add_argument("--bas-cycle", choices=("quarterly", "monthly"), default="quarterly")
    cash13_export_parser.add_argument("--lodgment-channel", choices=("original", "online", "agent"), default="original")
    cash13_export_parser.add_argument("--december-agent-date", action="store_true", default=False)
    cash13_export_parser.add_argument("--paygw-account", action="append")
    cash13_export_parser.add_argument("--paygw-withholder", choices=("small", "medium"), default=None)
    cash13_export_parser.add_argument("--deferred-bas-payer", action="store_true", default=False)
    cash13_export_parser.add_argument("--payroll", help="YAML file containing a list of payroll schedules")
    cash13_export_parser.add_argument("--loans", help="YAML file containing a list of loan repayment schedules")
    cash13_export_parser.add_argument("--paid-invoices", help="CSV of historical paid invoices with due_on")
    cash13_export_parser.add_argument("--paid-receipts", help="CSV of historical receipts for paid invoices")
    cash13_export_parser.add_argument("--weeks", type=int, default=13)
    cash13_export_parser.add_argument("--out", required=True)
    cash13_export_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.reporting", "command_cash13_from_export")
    )

    cash13_parser = subparsers.add_parser(
        "cash13",
        parents=[common],
        help="Write the 13-week cash flow workbook from a Cash13Config YAML, with an optional scenario compare",
    )
    cash13_parser.add_argument("--config", required=True)
    cash13_parser.add_argument("--out", required=True)
    cash13_parser.add_argument(
        "--scenarios", help="YAML with up to 8 named scenarios; adds a side-by-side Scenarios sheet")
    cash13_parser.add_argument("--overwrite", action="store_true", help="Replace an existing workbook")
    cash13_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.reporting", "command_cash13")
    )

    briefing_parser = subparsers.add_parser(
        "cash13-briefing",
        parents=[common],
        help="Write a single-file HTML briefing of the 13-week cash flow from a Cash13Config YAML",
    )
    briefing_parser.add_argument("--config", required=True)
    briefing_parser.add_argument("--out", required=True, help="The .html file to write")
    briefing_parser.add_argument("--title", default="13-week cash briefing")
    briefing_parser.add_argument("--overwrite", action="store_true", help="Replace an existing briefing")
    briefing_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.reporting", "command_cash13_briefing")
    )

    backtest_parser = subparsers.add_parser(
        "cash13-backtest",
        parents=[common],
        help="Score predicted receipt timing against due dates at historical cutoffs from paid-history CSVs",
    )
    backtest_parser.add_argument("--paid-invoices", required=True, help="CSV of historical paid invoices with due_on")
    backtest_parser.add_argument("--paid-receipts", required=True, help="CSV of historical receipts for paid invoices")
    backtest_parser.add_argument(
        "--as-of", type=date.fromisoformat, action="append", required=True,
        help="A historical cutoff date (YYYY-MM-DD); repeat for each snapshot")
    backtest_parser.add_argument("--weeks", type=int, default=13)
    backtest_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.reporting", "command_cash13_backtest")
    )

    mcp_parser = subparsers.add_parser(
        "mcp-serve",
        parents=[common],
        help="Serve the 13-week cash flow and variance tools over stdio MCP, confined to the folder",
    )
    mcp_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.reporting", "command_mcp_serve")
    )

    assumptions_parser = subparsers.add_parser(
        'model-assumptions', parents=[common], help='Review effective model assumptions and defaults as JSON',
    )
    assumptions_parser.add_argument('--config', required=True)
    assumptions_parser.add_argument('--previous-config')
    assumptions_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.reporting", "command_model_assumptions")
    )

    doctor_parser = subparsers.add_parser("doctor", parents=[common], help="Validate workspace contracts")
    doctor_parser.set_defaults(handler=command_doctor)

    correction_record_parser = subparsers.add_parser(
        "correction-record",
        parents=[common],
        help="Record one typed human correction into .fpa/corrections/",
    )
    correction_record_parser.add_argument("--slug", required=True)
    correction_record_parser.add_argument(
        "--type", required=True, choices=("parametric", "structural", "context")
    )
    correction_record_parser.add_argument("--target", required=True)
    correction_record_parser.add_argument(
        "--status", choices=("open", "applied", "superseded"), default="open"
    )
    correction_record_parser.add_argument("--date", required=True)
    correction_record_parser.add_argument("--notes", default="")
    correction_record_parser.add_argument("--override-path")
    correction_record_parser.add_argument("--override-value", type=float)
    correction_record_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.learning", "command_correction_record")
    )

    correction_list_parser = subparsers.add_parser(
        "correction-list",
        parents=[common],
        help="List recorded corrections",
    )
    correction_list_parser.add_argument(
        "--status", choices=("open", "applied", "superseded")
    )
    correction_list_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.learning", "command_correction_list")
    )

    scorecard_parser = subparsers.add_parser(
        "scorecard-render",
        parents=[common],
        help="Load all snapshots, render the scorecard, write .fpa/scorecard.md",
    )
    scorecard_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.learning", "command_scorecard_render")
    )

    experiment_list_parser = subparsers.add_parser(
        "experiment-list",
        parents=[common],
        help="List experiment records from .fpa/experiments/",
    )
    experiment_list_parser.add_argument(
        "--status",
        choices=("draft", "proposed", "accepted", "rejected", "reverted"),
    )
    experiment_list_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.learning", "command_experiment_list")
    )

    context_pack_parser = subparsers.add_parser(
        "context-pack",
        parents=[common],
        help="Build a bounded task-relevant memory pack from .fpa/ for an agent",
    )
    context_pack_parser.add_argument("--task", required=True)
    context_pack_parser.add_argument("--category", action="append", default=[])
    context_pack_parser.add_argument("--limit", type=int, default=8)
    context_pack_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.learning", "command_context_pack")
    )

    onboarding_render_parser = subparsers.add_parser(
        "onboarding-render",
        parents=[common],
        help="Write business-profile.md and initial-model-architecture.md from intake",
    )
    onboarding_render_parser.add_argument("--proposal-summary", required=True)
    onboarding_render_parser.add_argument("--overwrite", action="store_true", help="Replace existing profile and architecture proposal")
    onboarding_render_parser.add_argument("--connector", action="append", default=[])
    onboarding_render_parser.add_argument("--model-component", action="append", default=[])
    onboarding_render_parser.add_argument("--generated-skill", action="append", default=[])
    onboarding_render_parser.add_argument("--risk", action="append", default=[])
    onboarding_render_parser.add_argument("--validation-check", action="append", default=[])
    onboarding_render_parser.set_defaults(
        handler=_lazy_handler("pyfpa.cli_commands.learning", "command_onboarding_render")
    )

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
    handler: Callable[[Any], int] = args.handler
    try:
        return handler(args)
    except Exception as exc:
        root = _root(getattr(args, "path", "."))
        return _failure(args.command, root, "unexpected_error", str(exc))


if __name__ == "__main__":
    raise SystemExit(main())
