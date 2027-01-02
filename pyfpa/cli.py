# Modified to register typed command handlers directly.

from __future__ import annotations

import argparse
import json
from collections import Counter
from collections.abc import Sequence
from pathlib import Path
from typing import TYPE_CHECKING

from pyfpa.cli_helpers import (
    Handler,
    JsonArgumentParser,
    Register,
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
    if opened.initialized:
        return _initialized_status(opened)
    return _success(
        "status",
        opened.root,
        {
            "initialized": False,
            "workspace": str(opened.memory),
            "next_command": f"python3 -m pyfpa.cli init {json.dumps(str(opened.root))}",
        },
    )


def _initialized_status(opened: Workspace) -> int:
    root = opened.root
    workspace = opened.memory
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


def _workspace_commands(add: Register) -> None:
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


def build_parser() -> JsonArgumentParser:
    from pyfpa.cli_commands import learning, lineage, reporting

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
    lineage.register(add, _SOURCE_KINDS)
    reporting.register(add)
    add("doctor", command_doctor, "Validate workspace contracts")
    learning.register(add)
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
