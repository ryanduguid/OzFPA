# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Stage file exports beside their destination before replacing it."""

from __future__ import annotations

import ctypes
import errno
import os
import stat
import sys
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

_NO_HARD_LINKS = {errno.EPERM, errno.ENOSYS, errno.ENOTSUP, errno.EOPNOTSUPP}


def refuse_existing(path: Path, overwrite: bool, option: str = "--overwrite") -> None:
    """Refuse an output file that exists unless the caller asked to replace it."""
    if path.is_dir():
        raise ValueError(f"{path.name} is a directory; name a file instead")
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
        if overwrite:
            _replace(staged, destination)
        else:
            _publish_new(staged, destination)


def _replace(staged: Path, destination: Path) -> None:
    """Replace the previous file, and say what to do when a program has it open."""
    try:
        os.replace(staged, destination)
    except PermissionError as exc:
        if sys.platform == "win32":
            if _in_use(destination):
                advice = "If the file is open in Excel or another program, close it and try again."
                message = f"{destination.name}: {exc.strerror}. {advice}"
                raise PermissionError(exc.errno, message, None, exc.winerror) from exc
        raise


if sys.platform == "win32":

    def _in_use(path: Path) -> bool:
        """Say whether a program has the file open without letting others replace it."""
        from pyfpa.memory.workspace_writes import _close_handle, _create_file

        # Windows also reports 'Access is denied' for a read-only file, a folder or a missing permission.
        # Opening the file for deletion (DELETE, 0x10000) with all sharing (7) tells them apart. It changes nothing.
        # A rename onto itself could change the case of the name.
        handle = _create_file(str(path), 0x10000, 7, None, 3, 0, None)
        if handle == ctypes.c_void_p(-1).value:
            return ctypes.get_last_error() == 32  # ERROR_SHARING_VIOLATION
        _close_handle(handle)
        return False


def _publish_new(staged: Path, destination: Path) -> None:
    """Give the finished file its name in 1 step that refuses an existing file."""
    # Only Windows refuses to rename over an existing file.
    publish = os.rename if os.name == "nt" else os.link
    try:
        publish(staged, destination)
    except OSError as exc:
        if exc.errno in _NO_HARD_LINKS:
            raise ValueError(
                "this file system does not support hard links, so a new file cannot be saved without the risk of "
                "replacing another; save to a different drive, or allow the output to be overwritten"
            ) from exc
        raise
