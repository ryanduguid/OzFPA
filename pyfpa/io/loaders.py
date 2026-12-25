from __future__ import annotations

import os
import stat
from pathlib import Path
from typing import Any

import yaml

from pyfpa.analysis.sku import Sku
from pyfpa.cash13.scenarios import Scenario, check_scenarios
from pyfpa.cash13.schemas import Cash13Config
from pyfpa.config.loader import _UniqueKeySafeLoader
from pyfpa.io.atomic import staged_output


def read_yaml(path: str | Path) -> Any:
    """Parse a YAML file as UTF-8, whatever the platform's preferred encoding is.

    `pyfpa.memory` already reads and writes its YAML as UTF-8 explicitly. This
    pair is the same contract for the research and portfolio stores, so a
    workspace written on one machine reads back on another.
    """
    return yaml.safe_load(Path(path).read_text(encoding="utf-8"))


def read_optional_yaml(path: str | Path) -> Any:
    """Return an empty mapping for absence, but propagate broken paths and reads."""
    path = Path(path)
    try:
        path.lstat()
    except FileNotFoundError:
        for parent in path.parents:
            try:
                parent.lstat()
            except FileNotFoundError:
                continue
            if not stat.S_ISDIR(parent.stat().st_mode):
                raise
            return {}
        raise
    return read_yaml(path)


def dump_yaml(data: Any) -> str:
    return yaml.safe_dump(data, sort_keys=False)


def write_yaml(path: str | Path, data: Any) -> None:
    """Write `data` as UTF-8 YAML atomically, preserving key order."""
    _write_yaml(path, data, overwrite=True)


def _write_yaml(path: str | Path, data: Any, *, overwrite: bool) -> None:
    payload = dump_yaml(data)
    with staged_output(path, overwrite=overwrite) as staged:
        with staged.open("w", encoding="utf-8", newline="\n") as handle:
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())


def create_yaml(path: str | Path, data: Any) -> None:
    """Write `data` as UTF-8 YAML only if `path` does not exist yet.

    The finished file takes its name in 1 step that refuses an existing file, so a
    second writer cannot replace a record the first one just made and a failed
    write leaves no partial record to block the next try. Raises
    `FileExistsError` for a file or link already there.
    """
    if os.path.lexists(path):
        raise FileExistsError(path)
    _write_yaml(path, data, overwrite=False)


def load_cash13_config(path: str | Path) -> Cash13Config:
    """Load and validate a Cash13Config from a YAML file."""
    return Cash13Config.model_validate(read_yaml(path))


def load_cash13_scenarios(path: str | Path) -> list[Scenario]:
    """Load and validate a list of Scenario from a YAML file with a top-level `scenarios:` list."""
    loader = _UniqueKeySafeLoader(Path(path).read_text(encoding="utf-8"))
    try:
        data = loader.get_single_data()
    finally:
        loader.dispose()
    if not isinstance(data, dict) or not isinstance(data.get("scenarios"), list):
        raise ValueError("a scenarios file needs a top-level `scenarios:` list")
    unknown = sorted(set(data) - {"scenarios"}, key=repr)
    if unknown:
        raise ValueError(f"unexpected keys in scenarios file: {unknown}")
    return check_scenarios([Scenario.model_validate(item) for item in data["scenarios"]])


def load_skus(path: str | Path) -> list[Sku]:
    """Load a list of Sku from a YAML file with a top-level `skus:` list."""
    return [Sku.model_validate(item) for item in read_yaml(path)["skus"]]
