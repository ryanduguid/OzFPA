"""An existing workbook is replaced only when the caller asks for it."""

import errno
import hashlib
import os
import shutil
from pathlib import Path

import pytest
from openpyxl import load_workbook

from pyfpa.io.atomic import staged_output
from pyfpa.mcp_server import handle
from tests.conftest import call_mcp_tool, output_json

ROOT = Path(__file__).resolve().parents[1]
ARGUMENTS = {"config": "cash13.yaml", "out": "Client FS.xlsx"}


@pytest.fixture
def folder(tmp_path):
    shutil.copy(ROOT / "examples/ridgeline/cash13.yaml", tmp_path / "cash13.yaml")
    shutil.copy(ROOT / "examples/ridgeline/config.yaml", tmp_path / "config.yaml")
    return tmp_path


def _sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


@pytest.mark.parametrize(("command", "config", "sheet"), [
    ("cash13", "cash13.yaml", "Forecast"),
    ("model-export", "config.yaml", "Model"),
])
def test_command_keeps_an_existing_workbook_unless_told_to_replace_it(folder, run_cli, command, config, sheet):
    assert run_cli("init", str(folder)).returncode == 0
    out = folder / "Client FS.xlsx"
    arguments = (command, str(folder), "--config", str(folder / config), "--out", str(out))

    assert run_cli(*arguments).returncode == 0
    assert sheet in load_workbook(out).sheetnames

    out.write_bytes(b"an unrelated workbook")
    before = _sha256(out)
    refused = run_cli(*arguments)
    assert refused.returncode == 1
    assert output_json(refused)["error"]["message"] == (
        "Client FS.xlsx already exists; pass --overwrite to replace it")
    assert _sha256(out) == before

    assert run_cli(*arguments, "--overwrite").returncode == 0
    assert sheet in load_workbook(out).sheetnames


def test_mcp_tool_keeps_an_existing_workbook_unless_told_to_replace_it(folder):
    out = folder / ARGUMENTS["out"]
    assert "isError" not in call_mcp_tool(folder, "cash13_workbook", ARGUMENTS)
    assert load_workbook(out).sheetnames == ["Forecast"]

    out.write_bytes(b"an unrelated workbook")
    before = _sha256(out)
    for arguments in (ARGUMENTS, ARGUMENTS | {"overwrite": False}):
        refused = call_mcp_tool(folder, "cash13_workbook", arguments)
        assert refused["isError"] is True
        assert refused["content"][0]["text"] == (
            "Client FS.xlsx already exists; pass overwrite: true to replace it")
        assert _sha256(out) == before

    unclear = call_mcp_tool(folder, "cash13_workbook", ARGUMENTS | {"overwrite": "yes"})
    assert unclear["content"][0]["text"] == "overwrite must be a boolean"
    assert _sha256(out) == before

    assert "isError" not in call_mcp_tool(folder, "cash13_workbook", ARGUMENTS | {"overwrite": True})
    assert load_workbook(out).sheetnames == ["Forecast"]


def test_mcp_tool_declares_that_it_can_replace_a_file(folder):
    listed = handle(folder, {"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
    assert listed is not None and "error" not in listed
    tools = listed["result"]["tools"]
    assert isinstance(tools, list)
    spec = tools[0]
    assert spec["annotations"] == {"readOnlyHint": False, "destructiveHint": True, "openWorldHint": False}
    assert spec["inputSchema"]["properties"]["overwrite"]["default"] is False


def test_a_file_created_after_the_check_is_kept(tmp_path):
    out = tmp_path / "book.xlsx"
    with pytest.raises(FileExistsError):
        with staged_output(out, overwrite=False) as staged:
            staged.write_bytes(b"ours")
            out.write_bytes(b"theirs")
    assert out.read_bytes() == b"theirs"
    assert list(tmp_path.iterdir()) == [out]


@pytest.mark.parametrize("code, error, message", [
    (errno.EACCES, PermissionError, "in use"),
    (errno.EPERM, ValueError, "this file system does not support hard links"),
])
def test_a_failed_publication_leaves_nothing_behind(tmp_path, monkeypatch, code, error, message):
    def fail(source, destination):
        # The name must never hold an empty or partial file.
        assert not Path(destination).exists()
        raise OSError(code, "in use")

    monkeypatch.setattr(os, "rename", fail)
    monkeypatch.setattr(os, "link", fail)
    with pytest.raises(error, match=message):
        with staged_output(tmp_path / "book.xlsx", overwrite=False) as staged:
            staged.write_bytes(b"ours")
    assert list(tmp_path.iterdir()) == []


def test_a_directory_at_the_output_path_is_refused_without_suggesting_overwrite(folder, run_cli):
    assert run_cli("init", str(folder)).returncode == 0
    (folder / "taken.xlsx").mkdir()
    for flags in ([], ["--overwrite"]):
        result = run_cli("cash13", str(folder), "--config", str(folder / "cash13.yaml"),
                         "--out", str(folder / "taken.xlsx"), *flags)
        assert output_json(result)["error"]["message"] == "taken.xlsx is a directory; name a file instead"


def test_a_failed_briefing_keeps_the_previous_one(folder, run_cli, monkeypatch):
    assert run_cli("init", str(folder)).returncode == 0
    out = folder / "briefing.html"
    out.write_bytes(b"previous briefing")

    def fail(self, data):
        raise OSError("disk full")

    monkeypatch.setattr(Path, "write_bytes", fail)
    result = run_cli("cash13-briefing", str(folder), "--config", str(folder / "cash13.yaml"),
                     "--out", str(out), "--overwrite")
    assert result.returncode == 1
    assert out.read_bytes() == b"previous briefing"
