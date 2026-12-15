"""Directory-relative publication and the shared Python and Rust registry lock."""

from __future__ import annotations

import ctypes
import errno
import os
import stat
import sys
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from secrets import token_hex
from typing import BinaryIO

if sys.platform == "win32":
    import msvcrt
    from ctypes import wintypes

    _GENERIC_READ = 0x80000000
    _GENERIC_WRITE = 0x40000000
    _SHARE_READ_WRITE = 3
    _SHARE_DELETE = 4
    _OPEN_EXISTING = 3
    _OPEN_ALWAYS = 4
    _OPEN_REPARSE_POINT = 0x00200000
    _BACKUP_SEMANTICS = 0x02000000
    _ATTRIBUTE_TAG_INFO = 9

    _kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    _create_file = _kernel.CreateFileW
    _create_file.argtypes = [
        wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID,
        wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE,
    ]
    _create_file.restype = wintypes.HANDLE
    _get_info = _kernel.GetFileInformationByHandleEx
    _get_info.argtypes = [wintypes.HANDLE, ctypes.c_int, wintypes.LPVOID, wintypes.DWORD]
    _get_info.restype = wintypes.BOOL
    _close_handle = _kernel.CloseHandle
    _close_handle.argtypes = [wintypes.HANDLE]
    _close_handle.restype = wintypes.BOOL

    def _win_handle(path: Path, *, directory: bool, lock: bool) -> int:
        # Open the final component itself and refuse reparse points. Directory
        # handles omit share-delete, so their names stay pinned until close.
        access = _GENERIC_READ | (_GENERIC_WRITE if lock else 0)
        share = _SHARE_READ_WRITE if directory or lock else _SHARE_READ_WRITE | _SHARE_DELETE
        disposition = _OPEN_ALWAYS if lock else _OPEN_EXISTING
        flags = _OPEN_REPARSE_POINT | (_BACKUP_SEMANTICS if directory else 0)
        handle = _create_file(str(path), access, share, None, disposition, flags, None)
        if handle == ctypes.c_void_p(-1).value:
            raise ctypes.WinError(ctypes.get_last_error())
        info = (wintypes.DWORD * 2)()
        try:
            if not _get_info(handle, _ATTRIBUTE_TAG_INFO, ctypes.byref(info), ctypes.sizeof(info)):
                raise ctypes.WinError(ctypes.get_last_error())
            if info[0] & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                raise ValueError(f"workspace paths must not contain symlinks or reparse points: {path}")
            if bool(info[0] & stat.FILE_ATTRIBUTE_DIRECTORY) != directory:
                raise OSError(errno.ENOTDIR if directory else errno.EISDIR, "unexpected workspace file type", path)
        except BaseException:
            _close_handle(handle)
            raise
        return int(handle)
else:
    import fcntl


@dataclass(frozen=True, slots=True)
class Directory:
    path: Path
    fd: int | None

    def _name(self, name: str) -> Path:
        return self.path / name if self.fd is None else Path(name)

    def mkdir(self, name: str) -> bool:
        try:
            os.mkdir(self._name(name), dir_fd=self.fd)
        except FileExistsError:
            return False
        return True

    @contextmanager
    def directory(self, name: str, *, create: bool = False) -> Iterator[Directory]:
        path = self.path / name
        if create:
            self.mkdir(name)
        if sys.platform == "win32":
            handle = _win_handle(path, directory=True, lock=False)
            try:
                yield Directory(path, None)
            finally:
                _close_handle(handle)
        else:
            fd = os.open(self._name(name), os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=self.fd)
            try:
                yield Directory(path, fd)
            finally:
                os.close(fd)

    def _open(self, name: str, *, lock: bool = False) -> BinaryIO:
        leaf = self._name(name)
        if sys.platform == "win32":
            handle = _win_handle(self.path / name, directory=False, lock=lock)
            try:
                fd = msvcrt.open_osfhandle(handle, os.O_BINARY | (os.O_RDWR if lock else os.O_RDONLY))
            except BaseException:
                _close_handle(handle)
                raise
        else:
            mode = os.O_RDWR | os.O_CREAT if lock else os.O_RDONLY
            fd = os.open(leaf, mode | os.O_NOFOLLOW | os.O_NONBLOCK, 0o666, dir_fd=self.fd)
        try:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode):
                raise OSError(errno.EINVAL, "workspace path is not a regular file", self.path / name)
            return os.fdopen(fd, "r+b" if lock else "rb")
        except BaseException:
            os.close(fd)
            raise

    def read(self, name: str) -> str | None:
        try:
            handle = self._open(name)
        except FileNotFoundError:
            return None
        with handle:
            return handle.read().decode("utf-8")

    @contextmanager
    def transaction(self) -> Iterator[None]:
        with self._open(".registry.lock", lock=True) as lock:
            if sys.platform == "win32":
                lock.seek(0)
                msvcrt.locking(lock.fileno(), msvcrt.LK_LOCK, 1)
            else:
                fcntl.flock(lock.fileno(), fcntl.LOCK_EX)
            yield

    def write(self, name: str, text: str, *, replace: bool = False) -> None:
        leaf = self._name(name)
        try:
            info = os.stat(leaf, dir_fd=self.fd, follow_symlinks=False)
        except FileNotFoundError:
            info = None
        if info is not None:
            if not stat.S_ISREG(info.st_mode) or getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                raise ValueError(f"workspace path is not a regular file: {self.path / name}")
            if not replace:
                return

        stage = self._name(f".registry-{token_hex(16)}.tmp")
        fd = os.open(stage, os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0),
                     0o666, dir_fd=self.fd)
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(text)
                handle.flush()
                if info is not None and self.fd is not None:
                    os.fchmod(handle.fileno(), stat.S_IMODE(info.st_mode))
                os.fsync(handle.fileno())
            if replace:
                os.replace(stage, leaf, src_dir_fd=self.fd, dst_dir_fd=self.fd)
            else:
                try:
                    if sys.platform == "win32":
                        os.rename(stage, leaf)
                    else:
                        os.link(stage, leaf, src_dir_fd=self.fd, dst_dir_fd=self.fd)
                except FileExistsError:
                    pass
        finally:
            try:
                os.unlink(stage, dir_fd=self.fd)
            except FileNotFoundError:
                pass


@contextmanager
def open_directory(path: Path) -> Iterator[Directory]:
    """Open the caller-selected directory and hold it for relative operations."""
    with Directory(path.parent, None).directory(path.name or str(path)) as directory:
        yield directory
