from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import TYPE_CHECKING, Any, NoReturn

if TYPE_CHECKING:  # pragma: no cover
    from pydantic import BaseModel

    from pyfpa.memory.workspace_writes import Directory


def _read_registry[Registry: BaseModel](memory: Directory, path: Path, schema: type[Registry]) -> Registry:
    try:
        with memory.directory(path.parent.name) as parent:
            text = parent.read(path.name)
    except FileNotFoundError:
        text = None
    return _parse_registry(text, schema)


def _parse_registry[Registry: BaseModel](text: str | None, schema: type[Registry]) -> Registry:
    import yaml

    data = yaml.safe_load(text or "")
    return schema.model_validate({} if data is None else data)

SCHEMA_VERSION = 1
EXIT_OK = 0
EXIT_FAILED = 1
EXIT_USAGE = 2


class JsonArgumentParser(argparse.ArgumentParser):
    def error(self, message: str) -> NoReturn:
        _write_json(
            {
                "schema_version": SCHEMA_VERSION,
                "command": "usage",
                "ok": False,
                "error": {"type": "usage_error", "message": message},
            },
            stream=sys.stderr,
        )
        raise SystemExit(EXIT_USAGE)


def _write_json(payload: dict[str, Any], *, stream: Any = None) -> None:
    # Resolve sys.stdout on each call. Binding it as a default captures whatever
    # stream existed at import time, which is the wrong one once a caller or a
    # test has redirected stdout.
    if stream is None:
        stream = sys.stdout
    stream.write(json.dumps(payload, indent=2, sort_keys=True) + "\n")


def _success(command: str, root: Path, data: dict[str, Any]) -> int:
    _write_json(
        {
            "schema_version": SCHEMA_VERSION,
            "command": command,
            "ok": True,
            "root": str(root),
            "data": data,
        }
    )
    return EXIT_OK


def _failure(
    command: str,
    root: Path,
    error_type: str,
    message: str,
    *,
    data: dict[str, Any] | None = None,
) -> int:
    payload: dict[str, Any] = {
        "schema_version": SCHEMA_VERSION,
        "command": command,
        "ok": False,
        "root": str(root),
        "error": {"type": error_type, "message": message},
    }
    if data is not None:
        payload["data"] = data
    _write_json(payload)
    return EXIT_FAILED


def _root(path: str) -> Path:
    return Path(path).expanduser().resolve()


def _require_initialized(command: str, args: Any, action: str) -> int | None:
    """Return a failure result unless the company workspace already exists."""
    from pyfpa.memory.workspace import Workspace

    workspace = Workspace.open(args.path)
    if workspace.initialized:
        return None
    return _failure(
        command,
        workspace.root,
        "workspace_not_initialized",
        f"initialize the company workspace before {action}",
    )
