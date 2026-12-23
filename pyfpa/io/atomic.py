# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Stage file exports beside their destination before replacing it."""

from __future__ import annotations

import os
import stat
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path


def refuse_existing(path: Path, overwrite: bool, option: str = "--overwrite") -> None:
    """Refuse an output file that exists unless the caller asked to replace it."""
    if path.exists() and not overwrite:
        raise ValueError(f"{path.name} already exists; pass {option} to replace it")


@contextmanager
def staged_output(path: str | Path, *, overwrite: bool = True) -> Iterator[Path]:
    """Keep the previous export until the producer has closed a complete file.

    Resolve symlinks as direct file writes did. Replacement affects this one
    path; other hard links continue to refer to the previous file. Without
    `overwrite`, a file already at the path is kept and FileExistsError raised.
    """
    destination = Path(path).resolve()
    with tempfile.TemporaryDirectory(prefix=".fpa-export-", dir=destination.parent) as folder:
        staged = Path(folder) / destination.name
        yield staged
        if os.name != "nt" and destination.exists():
            staged.chmod(stat.S_IMODE(destination.stat().st_mode))
        if not overwrite:
            # Exclusive create claims the name, so a file another process adds first is kept.
            destination.open("xb").close()
        try:
            os.replace(staged, destination)
        except OSError:
            if not overwrite:
                destination.unlink()
            raise
