from __future__ import annotations

import argparse
import json
import math
from pathlib import Path
from typing import Any

import yaml

from pyfpa.cli_helpers import _failure, _require_initialized, _success
from pyfpa.memory.connectors import (
    connector_bundle_path,
    load_connector_manifests,
    scaffold_connector_bundle,
    validate_connector_bundle,
)
from pyfpa.memory.lineage import (
    MappingRegistry,
    MappingRule,
    SourceRecord,
    SourceRegistry,
    _validate_reconciliation_tolerances,
    flat_actuals_table,
    load_mapping_registry,
    load_source_registry,
    profile_table,
    reconcile_account_table,
    register_mapping,
    register_source,
)
from pyfpa.memory.workspace import Workspace
from pyfpa.memory.workspace_writes import Directory


def _read_registry[Registry: (SourceRegistry, MappingRegistry)](
    memory: Directory, path: Path, schema: type[Registry],
) -> Registry:
    try:
        with memory.directory(path.parent.name) as parent:
            text = parent.read(path.name)
    except FileNotFoundError:
        text = None
    return _parse_registry(text, schema)


def _parse_registry[Registry: (SourceRegistry, MappingRegistry)](
    text: str | None, schema: type[Registry],
) -> Registry:
    data = yaml.safe_load(text or "")
    return schema.model_validate({} if data is None else data)


def _expected_from_json(value: str | None) -> dict[str, float] | None:
    if value is None:
        return None
    def unique_pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
        result: dict[str, Any] = {}
        for key, amount in pairs:
            if key in result:
                raise ValueError(f"duplicate expected account: {key}")
            result[key] = amount
        return result
    expected = json.loads(value, object_pairs_hook=unique_pairs)

    def _is_amount(amount: Any) -> bool:
        # bool is a subclass of int, so `true` would pass as the number 1. Python's
        # json also accepts the NaN and Infinity literals, which are not totals.
        return (
            isinstance(amount, (int, float))
            and not isinstance(amount, bool)
            and math.isfinite(amount)
        )

    if not isinstance(expected, dict) or any(
        not isinstance(key, str) or not _is_amount(amount)
        for key, amount in expected.items()
    ):
        raise ValueError("--expected-json must be a JSON object of finite numeric totals")
    return {key: float(amount) for key, amount in expected.items()}


def command_source_register(args: argparse.Namespace) -> int:
    workspace = Workspace.open(args.path)
    root = workspace.root
    registry_path = workspace.source_registry_path
    if (failure := _require_initialized("source-register", args, "registering sources")) is not None:
        return failure
    try:
        source = SourceRecord(
            source_id=args.source_id,
            kind=args.kind,
            location=args.location,
            entity=args.entity,
            currency=args.currency,
            periods=args.period,
            extraction_method=args.extraction_method,
            refreshed_at=args.refreshed_at,
            notes=args.notes,
        )
        with workspace.registry_transaction() as memory, memory.directory(registry_path.parent.name, create=True) as parent:
            registry = register_source(
                _parse_registry(parent.read(registry_path.name), SourceRegistry),
                source,
                overwrite=args.overwrite,
            )
            parent.write(registry_path.name, yaml.safe_dump(registry.model_dump(), sort_keys=False), replace=True)
    except Exception as exc:
        return _failure("source-register", root, "invalid_source", str(exc))
    return _success(
        "source-register",
        root,
        {
            "source": source.model_dump(),
            "registry_path": str(registry_path),
            "source_count": len(registry.sources),
        },
    )


def command_source_list(args: argparse.Namespace) -> int:
    workspace = Workspace.open(args.path)
    root = workspace.root
    registry_path = workspace.source_registry_path
    if (failure := _require_initialized("source-list", args, "listing sources")) is not None:
        return failure
    try:
        with workspace.open_memory() as memory:
            registry = _read_registry(memory, registry_path, SourceRegistry)
    except Exception as exc:
        return _failure("source-list", root, "invalid_source_registry", str(exc))
    sources = [
        source for source in registry.sources
        if args.kind is None or source.kind == args.kind
    ]
    return _success(
        "source-list",
        root,
        {
            "sources": [source.model_dump() for source in sources],
            "source_count": len(sources),
            "registry_path": str(registry_path),
            "writes_performed": False,
        },
    )


def command_source_profile(args: argparse.Namespace) -> int:
    root = Workspace.open(args.path).root
    file_path = Path(args.file).expanduser()
    if not file_path.is_absolute():
        file_path = root / file_path
    try:
        profile = profile_table(file_path.resolve())
    except Exception as exc:
        return _failure("source-profile", root, "profile_failed", str(exc))
    return _success(
        "source-profile",
        root,
        {**profile, "writes_performed": False},
    )


def command_mapping_register(args: argparse.Namespace) -> int:
    workspace = Workspace.open(args.path)
    root = workspace.root
    registry_path = workspace.mapping_registry_path
    if (failure := _require_initialized("mapping-register", args, "registering mappings")) is not None:
        return failure
    try:
        with workspace.registry_transaction() as memory:
            sources = _read_registry(memory, workspace.source_registry_path, SourceRegistry)
            if not any(source.source_id == args.source_id for source in sources.sources):
                raise ValueError(f"source is not registered: {args.source_id}")
            mapping = MappingRule(
                source_id=args.source_id,
                source_value=args.source_value,
                target=args.target,
                status=args.status,
                rationale=args.rationale,
            )
            with memory.directory(registry_path.parent.name, create=True) as parent:
                registry = register_mapping(
                    _parse_registry(parent.read(registry_path.name), MappingRegistry),
                    mapping,
                    overwrite=args.overwrite,
                )
                parent.write(registry_path.name, yaml.safe_dump(registry.model_dump(), sort_keys=False), replace=True)
    except Exception as exc:
        return _failure("mapping-register", root, "invalid_mapping", str(exc))
    return _success(
        "mapping-register",
        root,
        {
            "mapping": mapping.model_dump(),
            "registry_path": str(registry_path),
            "mapping_count": len(registry.mappings),
        },
    )


def command_mapping_list(args: argparse.Namespace) -> int:
    workspace = Workspace.open(args.path)
    root = workspace.root
    registry_path = workspace.mapping_registry_path
    if (failure := _require_initialized("mapping-list", args, "listing mappings")) is not None:
        return failure
    try:
        with workspace.open_memory() as memory:
            registry = _read_registry(memory, registry_path, MappingRegistry)
    except Exception as exc:
        return _failure("mapping-list", root, "invalid_mapping_registry", str(exc))
    mappings = [
        mapping for mapping in registry.mappings
        if (args.source_id is None or mapping.source_id == args.source_id)
        and (args.status is None or mapping.status == args.status)
    ]
    return _success(
        "mapping-list",
        root,
        {
            "mappings": [mapping.model_dump() for mapping in mappings],
            "mapping_count": len(mappings),
            "registry_path": str(registry_path),
            "writes_performed": False,
        },
    )


def _reconcile_flat(args: argparse.Namespace, root: Path, file_path: Path, workspace: Workspace) -> int:
    if args.expected_json is not None:
        raise ValueError("--period-column takes no --expected-json; reconcile one month's table against its totals")
    _validate_reconciliation_tolerances(args.tolerance, args.abs_tolerance)
    result = flat_actuals_table(
        file_path,
        source_id=args.source_id,
        mappings=load_mapping_registry(workspace.mapping_registry_path),
        account_column=args.account_column,
        period_column=args.period_column,
        amount_column=args.amount_column,
    )
    if args.allow_unmapped:
        result["passed"] = not result["duplicates"] and not result["missing_periods"]
    if not result["passed"]:
        return _failure(
            "reconcile-source",
            root,
            "reconciliation_failed",
            "flat table contains duplicate account months, unmapped accounts or missing months",
            data=result,
        )
    return _success("reconcile-source", root, result)


def command_reconcile_source(args: argparse.Namespace) -> int:
    workspace = Workspace.open(args.path)
    root = workspace.root
    if (failure := _require_initialized("reconcile-source", args, "reconciling sources")) is not None:
        return failure
    try:
        source_registry = load_source_registry(workspace.source_registry_path)
        source = next(
            item for item in source_registry.sources
            if item.source_id == args.source_id
        )
        file_path = Path(args.file or source.location).expanduser()
        if not file_path.is_absolute():
            file_path = root / file_path
        if args.period_column:
            return _reconcile_flat(args, root, file_path.resolve(), workspace)
        result = reconcile_account_table(
            file_path.resolve(),
            source_id=args.source_id,
            mappings=load_mapping_registry(workspace.mapping_registry_path),
            account_column=args.account_column,
            amount_column=args.amount_column,
            expected=_expected_from_json(args.expected_json),
            tolerance=args.tolerance,
            abs_tolerance=args.abs_tolerance,
        )
        if args.allow_unmapped and not result["duplicates"]:
            expected_passed = all(
                item["within_tolerance"] for item in result["variances"].values()
            ) if result["expected_provided"] else True
            result["passed"] = expected_passed
        result["passed"] = bool(result["passed"] and result["expected_provided"])
    except StopIteration:
        return _failure(
            "reconcile-source",
            root,
            "source_not_found",
            f"source is not registered: {args.source_id}",
        )
    except Exception as exc:
        return _failure("reconcile-source", root, "reconciliation_failed", str(exc))
    if not result["passed"]:
        return _failure(
            "reconcile-source",
            root,
            "reconciliation_failed",
            "source lacks expected totals or contains duplicates, unmapped values, or out-of-tolerance totals",
            data=result,
        )
    return _success("reconcile-source", root, result)


def command_connector_scaffold(args: argparse.Namespace) -> int:
    workspace = Workspace.open(args.path)
    root = workspace.root
    if (failure := _require_initialized("connector-scaffold", args, "scaffolding connectors")) is not None:
        return failure
    fixture = Path(args.fixture).expanduser()
    if not fixture.is_absolute():
        fixture = root / fixture
    try:
        sources = load_source_registry(workspace.source_registry_path)
        if not any(source.source_id == args.source_id for source in sources.sources):
            raise ValueError(f"source is not registered: {args.source_id}")
        manifest, reconciliation = scaffold_connector_bundle(
            root,
            name=args.name,
            source_id=args.source_id,
            description=args.description,
            auth_method=args.auth_method,
            fixture=fixture.resolve(),
            account_column=args.account_column,
            amount_column=args.amount_column,
            mappings=load_mapping_registry(workspace.mapping_registry_path),
            overwrite=args.overwrite,
        )
    except Exception as exc:
        return _failure(
            "connector-scaffold",
            root,
            "connector_scaffold_failed",
            str(exc),
        )
    return _success(
        "connector-scaffold",
        root,
        {
            "manifest": manifest.model_dump(),
            "bundle_path": str(connector_bundle_path(root, manifest.name)),
            "fixture_reconciliation": reconciliation,
            "next_command": (
                f"python3 -m pyfpa.cli connector-validate {json.dumps(str(root))} "
                f"--name {manifest.name}"
            ),
        },
    )


def command_connector_list(args: argparse.Namespace) -> int:
    workspace = Workspace.open(args.path)
    root = workspace.root
    if (failure := _require_initialized("connector-list", args, "listing connectors")) is not None:
        return failure
    try:
        manifests = [
            manifest
            for manifest in load_connector_manifests(root)
            if args.source_id is None or manifest.source_id == args.source_id
        ]
    except Exception as exc:
        return _failure(
            "connector-list",
            root,
            "invalid_connector_manifest",
            str(exc),
        )
    return _success(
        "connector-list",
        root,
        {
            "connectors": [manifest.model_dump() for manifest in manifests],
            "connector_count": len(manifests),
            "writes_performed": False,
        },
    )


def command_connector_validate(args: argparse.Namespace) -> int:
    workspace = Workspace.open(args.path)
    root = workspace.root
    if (failure := _require_initialized("connector-validate", args, "validating connectors")) is not None:
        return failure
    try:
        result = validate_connector_bundle(
            root,
            name=args.name,
            mappings=load_mapping_registry(workspace.mapping_registry_path),
        )
    except Exception as exc:
        return _failure(
            "connector-validate",
            root,
            "connector_validation_failed",
            str(exc),
        )
    if not result["passed"]:
        return _failure(
            "connector-validate",
            root,
            "connector_validation_failed",
            "connector fixture output failed reconciliation",
            data=result,
        )
    return _success("connector-validate", root, result)
