# Modified to type command results and check the workspace once.

from __future__ import annotations

import argparse
import json
import sys
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import TYPE_CHECKING, Literal, NoReturn, NotRequired, TextIO, TypedDict

if TYPE_CHECKING:  # pragma: no cover
    from pydantic import BaseModel

    from pyfpa.memory.workspace import Workspace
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


class _Success(TypedDict):
    schema_version: int
    command: str
    ok: Literal[True]
    root: str
    data: Mapping[str, object]


class _Failure(TypedDict):
    schema_version: int
    command: str
    ok: Literal[False]
    root: NotRequired[str]
    error: dict[str, str]
    data: NotRequired[Mapping[str, object]]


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


def _write_json(payload: _Success | _Failure, *, stream: TextIO | None = None) -> None:
    # Resolve sys.stdout on each call. Binding it as a default captures whatever
    # stream existed at import time, which is the wrong one once a caller or a
    # test has redirected stdout.
    target = sys.stdout if stream is None else stream
    target.write(json.dumps(payload, indent=2, sort_keys=True) + "\n")


def _success(command: str, root: Path, data: Mapping[str, object]) -> int:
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
    data: Mapping[str, object] | None = None,
) -> int:
    payload: _Failure = {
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


type Handler = Callable[[argparse.Namespace], int]
type Register = Callable[[str, Handler, str], JsonArgumentParser]
type _WorkspaceHandler = Callable[[argparse.Namespace, Workspace], int]


def _in_workspace(command: str, action: str) -> Callable[[_WorkspaceHandler], Handler]:
    """Resolve once so the handler uses the workspace whose state was checked."""
    def decorate(handler: _WorkspaceHandler) -> Handler:
        def run(args: argparse.Namespace) -> int:
            from pyfpa.memory.workspace import Workspace

            workspace = Workspace.open(args.path)
            if workspace.initialized:
                return handler(args, workspace)
            return _failure(
                command,
                workspace.root,
                "workspace_not_initialized",
                f"initialize the company workspace before {action}",
            )

        run.__module__ = handler.__module__
        run.__name__ = handler.__name__
        run.__qualname__ = handler.__qualname__
        return run

    return decorate
