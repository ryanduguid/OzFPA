# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

import os
from pathlib import Path

import pytest
from pydantic import BaseModel

from pyfpa.cli_helpers import _read_registry
from pyfpa.memory.workspace_writes import open_directory


class Registry(BaseModel):
    entries: list[str] = []


def test_registry_in_a_missing_folder_reads_as_empty(tmp_path):
    with open_directory(tmp_path) as memory:
        assert _read_registry(memory, Path("absent/registry.yaml"), Registry) == Registry()


def test_reads_and_writes_refuse_a_folder_in_place_of_a_file(tmp_path):
    (tmp_path / "registry.yaml").mkdir()
    with open_directory(tmp_path) as memory:
        with pytest.raises(OSError):
            memory.read("registry.yaml")
        with pytest.raises(ValueError, match="not a regular file"):
            memory.write("registry.yaml", "entries: []\n", replace=True)
    assert os.listdir(tmp_path) == ["registry.yaml"]


def test_a_file_published_first_by_another_writer_is_kept(tmp_path, monkeypatch):
    (tmp_path / "registry.yaml").write_text("theirs\n", encoding="utf-8")
    stat = os.stat

    def unseen(path, **kwargs):
        if Path(path).name == "registry.yaml":
            raise FileNotFoundError(path)
        return stat(path, **kwargs)

    with open_directory(tmp_path) as memory:
        monkeypatch.setattr(os, "stat", unseen)
        memory.write("registry.yaml", "ours\n")
    assert (tmp_path / "registry.yaml").read_text(encoding="utf-8") == "theirs\n"
    assert os.listdir(tmp_path) == ["registry.yaml"]
