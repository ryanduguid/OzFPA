import io
import json
import os
import shutil
import subprocess
import sys
from datetime import date
from pathlib import Path

import pytest
from openpyxl import load_workbook

from pyfpa import mcp_server
from pyfpa.cash13.backtest import backtest_receivables_report
from pyfpa.cli import main
from pyfpa.mcp_server import PROTOCOL_VERSIONS, confined_path, handle, serve
from tests.conftest import call_mcp_tool as _call

ROOT = Path(__file__).resolve().parents[1]
CASH13 = ROOT / "examples/ridgeline/cash13.yaml"
EXPORT = {
    "balance_sheet": "xero_bs.csv", "bank_accounts": ["090"], "window_start": "2026-10-01",
    "balance_sheet_date": "2026-09-30", "receivables": "aged-receivables.csv",
    "payables": "aged-payables.csv", "bas_accounts": ["820", "826"],
}


def _session(folder, *messages):
    out = io.StringIO()
    lines = [m if isinstance(m, str) else json.dumps(m) for m in messages]
    serve(folder, io.StringIO("\n".join(lines) + "\n"), out)
    return [json.loads(line) for line in out.getvalue().splitlines()]


@pytest.fixture
def folder(tmp_path):
    shutil.copy(CASH13, tmp_path / "cash13.yaml")
    return tmp_path


def test_handshake_lists_the_tools_and_ignores_notifications(folder):
    replies = _session(
        folder,
        {"jsonrpc": "2.0", "id": 1, "method": "initialize",
         "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "t", "version": "1"}}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        "",
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
        {"jsonrpc": "2.0", "id": 3, "method": "ping"},
    )
    assert [r["id"] for r in replies] == [1, 2, 3]
    init = replies[0]["result"]
    assert init["protocolVersion"] == "2025-06-18"
    assert init["capabilities"] == {"tools": {}}
    assert init["serverInfo"]["name"] == "openfpa"
    assert [t["name"] for t in replies[1]["result"]["tools"]] == ["cash13_workbook", "cash13_backtest", "variance_summary"]
    assert replies[2]["result"] == {}


WRITING_TOOLS = {"cash13_workbook"}


def test_every_listed_tool_that_only_reads_declares_read_only(folder):
    reply = handle(folder, {"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
    assert reply is not None and "error" not in reply
    tools = reply["result"]["tools"]
    assert isinstance(tools, list)
    for tool in tools:
        read_only = tool.get("annotations", {}).get("readOnlyHint", False)
        assert read_only is (tool["name"] not in WRITING_TOOLS), tool["name"]


def test_an_unknown_protocol_version_gets_the_latest(folder):
    reply = handle(folder, {"jsonrpc": "2.0", "id": 1, "method": "initialize",
                            "params": {"protocolVersion": "1999-01-01"}})
    assert reply is not None and "error" not in reply
    assert reply["result"]["protocolVersion"] == PROTOCOL_VERSIONS[0]


MODERN = {"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientCapabilities": {}}}


def test_a_modern_client_discovers_and_calls_without_a_handshake(folder):
    replies = _session(
        folder,
        {"jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": MODERN},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": MODERN},
        {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
         "params": {**MODERN, "name": "variance_summary", "arguments": {"model": {}, "actual": {}}}},
    )
    discover, listed, called = (reply["result"] for reply in replies)
    assert discover["supportedVersions"] == ["2026-07-28", *PROTOCOL_VERSIONS]
    assert discover["capabilities"] == {"tools": {}}
    assert discover["_meta"]["io.modelcontextprotocol/serverInfo"]["name"] == "openfpa"
    for cacheable in (discover, listed):
        assert (cacheable["resultType"], cacheable["ttlMs"], cacheable["cacheScope"]) == ("complete", 0, "public")
    assert [t["name"] for t in listed["tools"]] == ["cash13_workbook", "cash13_backtest", "variance_summary"]
    assert called["resultType"] == "complete"
    assert "ttlMs" not in called
    assert called["structuredContent"]["lines"] == []


def test_a_request_version_the_server_lacks_is_refused_with_the_supported_list(folder):
    reply = handle(folder, {"jsonrpc": "2.0", "id": 1, "method": "tools/list",
                            "params": {"_meta": {"io.modelcontextprotocol/protocolVersion": "1900-01-01"}}})
    assert reply == {"jsonrpc": "2.0", "id": 1, "error": {
        "code": -32022, "message": "Unsupported protocol version",
        "data": {"supported": ["2026-07-28", *PROTOCOL_VERSIONS], "requested": "1900-01-01"}}}


def test_server_version_falls_back_outside_an_installed_package(monkeypatch):
    from importlib.metadata import PackageNotFoundError

    def missing(_name):
        raise PackageNotFoundError

    monkeypatch.setattr(mcp_server, "version", missing)
    assert mcp_server._server_version() == "source"


@pytest.mark.parametrize(
    ("message", "code"),
    [
        ("{not json", -32700),
        ([{"jsonrpc": "2.0", "id": 1, "method": "ping"}], -32600),
        ({"jsonrpc": "1.0", "id": 1, "method": "ping"}, -32600),
        ({"jsonrpc": "2.0", "id": 1, "method": "resources/list"}, -32601),
        ({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": [1]}, -32602),
        ({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "rm"}}, -32602),
        ({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
          "params": {"name": "variance_summary", "arguments": [1]}}, -32602),
    ],
)
def test_protocol_errors_get_json_rpc_error_codes(folder, message, code):
    (reply,) = _session(folder, message)
    assert reply["error"]["code"] == code


def test_cash13_tool_writes_the_workbook_and_returns_the_runway(folder):
    result = _call(folder, "cash13_workbook", {"config": "cash13.yaml", "out": "out/cash13.xlsx"})
    assert "isError" not in result
    data = result["structuredContent"]
    assert json.loads(result["content"][0]["text"]) == data
    assert data["workbook"] == "out/cash13.xlsx"
    assert data["weeks"] == 13
    assert data["runway"]["min_week"] in range(1, 14)
    ws = load_workbook(folder / "out/cash13.xlsx")["Forecast"]
    assert ws.max_row == 14
    assert ws.cell(row=14, column=1).value == 13


@pytest.mark.parametrize(
    ("arguments", "message"),
    [
        ({"config": "../cash13.yaml", "out": "a.xlsx"}, "leaves the server folder"),
        ({"config": str(CASH13), "out": "a.xlsx"}, "must be relative"),
        ({"config": "/etc/passwd", "out": "a.xlsx"}, "must be relative"),
        ({"config": "", "out": "a.xlsx"}, "non-empty path"),
        ({"out": "a.xlsx"}, "non-empty path"),
        ({"config": "cash13.yaml", "out": "sub/../../a.xlsx"}, "leaves the server folder"),
        ({"config": "cash13.yaml", "out": "a.csv"}, ".xlsx"),
        ({"config": "missing.yaml", "out": "a.xlsx"}, "missing.yaml"),
    ],
)
def test_cash13_tool_refuses_paths_outside_the_folder_and_bad_files(folder, arguments, message):
    result = _call(folder, "cash13_workbook", arguments)
    assert result["isError"] is True
    assert message in result["content"][0]["text"]
    assert not list(folder.glob("*.xlsx"))


def test_tools_refuse_unknown_arguments_before_writing_a_workbook(folder):
    rejected = _call(folder, "cash13_workbook", {
        "config": "cash13.yaml", "out": "cash13.xlsx", "scenarois": "scenarios.yaml",
    })
    assert rejected["isError"] is True
    assert "unknown keys: ['scenarois']" in rejected["content"][0]["text"]
    assert not (folder / "cash13.xlsx").exists()
    variance = _call(folder, "variance_summary", {"model": {}, "actual": {}, "tolerence": 1})
    assert variance["isError"] is True
    assert "unknown keys: ['tolerence']" in variance["content"][0]["text"]


def test_cash13_tool_refuses_to_overwrite_its_config(folder):
    (folder / "c.xlsx").write_bytes((folder / "cash13.yaml").read_bytes())
    result = _call(folder, "cash13_workbook", {"config": "c.xlsx", "out": "c.xlsx"})
    assert result["isError"] is True
    assert "overwrite" in result["content"][0]["text"]


def test_a_symlink_out_of_the_folder_is_refused(tmp_path):
    inside, outside = tmp_path / "inside", tmp_path / "outside"
    inside.mkdir()
    outside.mkdir()
    shutil.copy(CASH13, outside / "cash13.yaml")
    try:
        os.symlink(outside, inside / "link", target_is_directory=True)
    except OSError:
        pytest.skip("symbolic links need privileges on this platform")
    result = _call(inside, "cash13_workbook", {"config": "link/cash13.yaml", "out": "a.xlsx"})
    assert result["isError"] is True
    assert "leaves the server folder" in result["content"][0]["text"]


def test_confined_path_accepts_a_nested_path(tmp_path):
    root = tmp_path.resolve()
    assert confined_path(root, "a/b/../c.yaml", label="x") == root / "a" / "c.yaml"


def test_cash13_tool_reports_an_invalid_config(folder):
    (folder / "bad.yaml").write_text("opening_cash: [\n", encoding="utf-8")
    (folder / "wrong.yaml").write_text("opening_cash: 1\nweekz: 13\n", encoding="utf-8")
    for name in ("bad.yaml", "wrong.yaml"):
        result = _call(folder, "cash13_workbook", {"config": name, "out": "a.xlsx"})
        assert result["isError"] is True


@pytest.fixture
def backtest_folder(folder):
    for name in ("paid-invoices.csv", "paid-receipts.csv"):
        shutil.copy(ROOT / "tests/fixtures/cash13-backtest" / name, folder / name)
    return folder


def test_cash13_backtest_tool_matches_the_cli_and_the_library(backtest_folder, run_cli):
    folder = backtest_folder
    arguments = {"paid_invoices": "paid-invoices.csv", "paid_receipts": "paid-receipts.csv",
                 "as_of_dates": ["2026-09-01"], "weeks": 4}
    result = _call(folder, "cash13_backtest", arguments)
    assert "isError" not in result
    assert json.loads(result["content"][0]["text"]) == result["structuredContent"]
    library = backtest_receivables_report(folder / "paid-invoices.csv", folder / "paid-receipts.csv",
                                          [date(2026, 9, 1)], weeks=4)
    cli = run_cli("cash13-backtest", str(folder), "--paid-invoices", str(folder / "paid-invoices.csv"),
                  "--paid-receipts", str(folder / "paid-receipts.csv"), "--as-of", "2026-09-01", "--weeks", "4")
    assert result["structuredContent"] == library == json.loads(cli.stdout)["data"]
    assert library["summary"]["due_date"]["mae_days"] == 14.0
    spec = next(spec for spec, _ in mcp_server.TOOLS.values() if spec["name"] == "cash13_backtest")
    assert spec["annotations"]["readOnlyHint"] is True
    assert sorted(p.name for p in folder.iterdir()) == ["cash13.yaml", "paid-invoices.csv", "paid-receipts.csv"]


@pytest.mark.parametrize(
    ("arguments", "message"),
    [
        ({"as_of_dates": "2026-09-01"}, "list of YYYY-MM-DD dates"),
        ({"as_of_dates": ["1/09/2026"]}, "list of YYYY-MM-DD dates"),
        ({"as_of_dates": [20260901]}, "list of YYYY-MM-DD dates"),
        ({"as_of_dates": []}, "at least one snapshot date"),
        ({"as_of_dates": ["2026-09-01"], "weeks": 0}, "weeks must be a whole number from 1 to 52"),
        ({"as_of_dates": ["2026-09-01"], "weeks": 53}, "weeks must be a whole number from 1 to 52"),
        ({"as_of_dates": ["2026-09-01"], "weeks": True}, "weeks must be a whole number from 1 to 52"),
        ({"as_of_dates": ["2026-09-01"], "weeks": "13"}, "weeks must be a whole number from 1 to 52"),
        ({"as_of_dates": ["2026-09-01"], "paid_invoices": "../paid-invoices.csv"}, "leaves the server folder"),
        ({"as_of_dates": ["2026-09-01"], "paid_receipts": "missing.csv"}, "missing.csv"),
    ],
)
def test_cash13_backtest_tool_refuses_bad_arguments(backtest_folder, arguments, message):
    result = _call(backtest_folder, "cash13_backtest", {
        "paid_invoices": "paid-invoices.csv", "paid_receipts": "paid-receipts.csv", **arguments})
    assert result["isError"] is True
    assert message in result["content"][0]["text"]
    assert str(backtest_folder.resolve()) not in result["content"][0]["text"]


def test_cash13_backtest_tool_accepts_52_weeks(backtest_folder):
    result = _call(backtest_folder, "cash13_backtest", {
        "paid_invoices": "paid-invoices.csv", "paid_receipts": "paid-receipts.csv",
        "as_of_dates": ["2026-09-01"], "weeks": 52})
    assert len(result["structuredContent"]["weekly_comparison"]) == 52


def test_a_file_error_names_the_path_in_the_folder_not_the_server_folder(backtest_folder):
    (backtest_folder / "sub").mkdir()
    for receipts, shown in (("sub/missing.csv", "sub/missing.csv"), ("sub", "sub")):
        text = _call(backtest_folder, "cash13_backtest", {
            "paid_invoices": "paid-invoices.csv", "paid_receipts": receipts,
            "as_of_dates": ["2026-09-01"]})["content"][0]["text"]
        assert text.endswith(": " + shown)
        assert str(backtest_folder.resolve()) not in text
    # A failure that names a file outside the folder gives its name only.
    outside = mcp_server._error_text(backtest_folder, FileNotFoundError(2, "No such file", "/elsewhere/x.csv"))
    assert outside == "No such file: x.csv"


def test_variance_summary_ranks_and_flags_lines(folder):
    result = _call(folder, "variance_summary", {
        "model": {"revenue": 110.0, "opex": 50, "other": 5},
        "actual": {"revenue": 100.0, "opex": 50.2, "other": 0},
        "tolerance": 0.05,
    })
    data = result["structuredContent"]
    by_line = {line["line"]: line for line in data["lines"]}
    assert by_line["revenue"]["variance"] == pytest.approx(10.0)
    assert by_line["revenue"]["variance_pct"] == pytest.approx(0.1)
    assert by_line["revenue"]["within_tolerance"] is False
    assert by_line["opex"]["within_tolerance"] is True
    assert by_line["other"]["variance_pct"] is None
    assert data["outside_tolerance"] == ["revenue", "other"]
    assert data["largest_variance_line"] == "revenue"
    assert data["net_variance"] == pytest.approx(14.8)
    assert data["tolerance"] == 0.05


def test_variance_summary_breaks_ties_in_actual_order(folder):
    data = _call(folder, "variance_summary", {
        "model": {"first": 6, "second": -2},
        "actual": {"second": -4, "first": 8},
        "tolerance": 0.25,
    })["structuredContent"]
    assert [row["line"] for row in data["lines"]] == ["second", "first"]
    assert data["largest_variance_line"] == "second"
    assert data["outside_tolerance"] == ["second"]
    assert data["net_variance"] == 0


def test_variance_summary_of_no_lines_is_empty(folder):
    data = _call(folder, "variance_summary", {"model": {}, "actual": {}})["structuredContent"]
    assert data == {"tolerance": 0.01, "lines": [], "outside_tolerance": [],
                    "largest_variance_line": None, "net_variance": 0}


@pytest.mark.parametrize(
    ("arguments", "message"),
    [
        ({"model": {"a": 1}}, "actual must be an object"),
        ({"model": {"a": "1"}, "actual": {"a": 1}}, "must be a number"),
        ({"model": {"a": True}, "actual": {"a": 1}}, "must be a number"),
        ({"model": {"a": 1}, "actual": {"b": 1}}, "line sets differ"),
        ({"model": {"a": 1}, "actual": {"a": 1}, "tolerance": -1}, "tolerance"),
        ({"model": {"a": 1}, "actual": {"a": 1}, "tolerance": True}, "tolerance"),
        ({"model": {"a": 1e308}, "actual": {"a": -1e308}}, "finite"),
    ],
)
def test_variance_summary_refuses_bad_arguments(folder, arguments, message):
    result = _call(folder, "variance_summary", arguments)
    assert result["isError"] is True
    assert message in result["content"][0]["text"]


def test_malformed_calls_leave_the_session_running(folder):
    huge = "1" + "0" * 400  # a JSON integer too large for a float
    replies = _session(
        folder,
        {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": ["variance_summary"]}},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": {"a": 1}}},
        '{"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "variance_summary",'
        f' "arguments": {{"model": {{"a": {huge}}}, "actual": {{"a": 1}}}}}}}}',
        '{"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "variance_summary",'
        f' "arguments": {{"model": {{"a": 1}}, "actual": {{"a": 1}}, "tolerance": {huge}}}}}}}',
        {"jsonrpc": "2.0", "id": 5, "method": "ping"},
    )
    assert [r["id"] for r in replies] == [1, 2, 3, 4, 5]
    assert [r["error"]["code"] for r in replies[:2]] == [-32602, -32602]
    assert [r["result"]["isError"] for r in replies[2:4]] == [True, True]
    assert replies[4]["result"] == {}


def test_numbers_json_cannot_echo_leave_the_session_running(folder):
    replies = _session(
        folder,
        '{"jsonrpc": "2.0", "id": 1e400, "method": "ping"}',
        '{"jsonrpc": "2.0", "id": NaN, "method": "ping"}',
        '{"jsonrpc": "2.0", "id": ' + "1" * 5000 + ', "method": "ping"}',
        {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
            "name": "variance_summary",
            "arguments": {"model": {"a": 1e308, "b": 1e308}, "actual": {"a": 0, "b": 0}}}},
        {"jsonrpc": "2.0", "id": 5, "method": "ping"},
    )
    assert [r["id"] for r in replies] == [None, None, None, 4, 5]
    assert [r["error"]["code"] for r in replies[:3]] == [-32700] * 3
    assert replies[3]["result"]["isError"] is True
    assert replies[4]["result"] == {}


def test_nesting_and_odd_ids_leave_the_session_running(folder, monkeypatch):
    deep = "[" * 100_000 + "]" * 100_000
    nested_id = '{"jsonrpc": "2.0", "id": ' + "[" * 900 + "]" * 900 + ', "method": "ping"}'
    replies = _session(
        folder,
        deep,
        nested_id,
        {"jsonrpc": "2.0", "id": True, "method": "ping"},
        {"jsonrpc": "2.0", "id": 1.5, "method": "ping"},
        {"jsonrpc": "2.0", "id": {"a": 1}, "method": 3},
        {"jsonrpc": "2.0", "id": "s", "method": "ping"},
    )
    codes = [r.get("error", {}).get("code") for r in replies]
    # Whether 100,000 levels exceed the parser's stack depends on the platform's
    # stack size: a parse error where they do, an invalid request where they do not.
    assert codes[0] in (-32700, -32600)
    assert codes[1:] == [-32600, -32600, -32600, -32600, None]
    assert [r["id"] for r in replies] == [None, None, None, None, None, "s"]

    def too_deep(*args, **kwargs):
        raise RecursionError("maximum recursion depth exceeded")

    with monkeypatch.context() as patch:
        patch.setattr(json, "loads", too_deep)
        out = io.StringIO()
        serve(folder, io.StringIO('{"jsonrpc": "2.0", "id": 8, "method": "ping"}\n'), out)
    assert json.loads(out.getvalue())["error"]["code"] == -32700

    real_handle, calls = mcp_server.handle, []

    def broken_once(root, message):
        calls.append(message)
        if len(calls) == 1:
            raise RuntimeError("boom")
        return real_handle(root, message)

    monkeypatch.setattr(mcp_server, "handle", broken_once)
    (crash, again) = _session(folder, {"jsonrpc": "2.0", "id": 9, "method": "ping"},
                              {"jsonrpc": "2.0", "id": 10, "method": "ping"})
    assert crash == {"jsonrpc": "2.0", "id": 9,
                     "error": {"code": -32603, "message": "internal error: boom"}}
    assert again == {"jsonrpc": "2.0", "id": 10, "result": {}}

    surrogate = _session(folder, '{"jsonrpc": "2.0", "id": 11, "method": "\udcff"}',
                         {"jsonrpc": "2.0", "id": 12, "method": "ping"})
    assert [r.get("error", {}).get("code") for r in surrogate] == [-32700, None]


def test_serve_refuses_a_missing_folder(tmp_path):
    with pytest.raises(ValueError, match="does not exist"):
        serve(tmp_path / "nope", io.StringIO(""), io.StringIO())


def test_cli_refuses_a_missing_folder(tmp_path, run_cli):
    result = run_cli("mcp-serve", str(tmp_path / "nope"))
    assert result.returncode != 0
    assert json.loads(result.stdout)["error"]["type"] == "invalid_folder"


def test_cli_serves_utf8_lines_in_process(folder, monkeypatch):
    request = {"jsonrpc": "2.0", "id": "é", "method": "ping"}
    stdin = io.TextIOWrapper(io.BytesIO((json.dumps(request, ensure_ascii=False) + "\n").encode()))
    stdout_bytes = io.BytesIO()
    stdout = io.TextIOWrapper(stdout_bytes)
    monkeypatch.setattr(sys, "stdin", stdin)
    monkeypatch.setattr(sys, "stdout", stdout)
    assert main(["mcp-serve", str(folder)]) == 0
    stdout.flush()
    raw = stdout_bytes.getvalue()
    assert raw.endswith(b"}\n") and b"\r" not in raw
    assert json.loads(raw.decode("utf-8"))["id"] == "é"


def test_stdio_session_in_a_real_process(folder):
    """The console contract: a separate process speaking MCP over its pipes."""
    messages = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize",
         "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                    "clientInfo": {"name": "t", "version": "1"}}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/call",
         "params": {"name": "cash13_workbook",
                    "arguments": {"config": "cash13.yaml", "out": "cash13.xlsx"}}},
        {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
         "params": {"name": "variance_summary",
                    "arguments": {"model": {"cash": 2.0}, "actual": {"cash": 1.0}}}},
    ]
    done = subprocess.run(  # nosec B603: fixed argv, this interpreter, no shell
        [sys.executable, "-m", "pyfpa.cli", "mcp-serve", str(folder)],
        # A line that is not UTF-8 gets a parse error and the session carries on.
        input=b'{"jsonrpc": "2.0", "id": 0, "method": "\xff"}\n'
        + "".join(json.dumps(m) + "\n" for m in messages).encode(),
        capture_output=True, timeout=120, cwd=ROOT, check=True,
    )
    replies = [json.loads(line) for line in done.stdout.decode("utf-8").splitlines()]
    assert [r["id"] for r in replies] == [None, 1, 2, 3]
    assert replies[0]["error"]["code"] == -32700
    assert replies[1]["result"]["protocolVersion"] == "2025-11-25"
    assert replies[2]["result"]["structuredContent"]["workbook"] == "cash13.xlsx"
    assert replies[3]["result"]["structuredContent"]["outside_tolerance"] == ["cash"]
    assert (folder / "cash13.xlsx").exists()


def test_cash13_tool_compares_scenarios_and_writes_scenarios_sheet(folder):
    (folder / "scenarios.yaml").write_text(
        "scenarios:\n"
        "  - name: Upside\n"
        "    opening_cash: 250000\n"
        "    extra_receipts:\n"
        "      3: 80000\n"
        "  - name: Cost shock\n"
        "    extra_payments:\n"
        "      2: 50000\n",
        encoding="utf-8",
    )
    result = _call(folder, "cash13_workbook", {
        "config": "cash13.yaml", "out": "out/cash13.xlsx", "scenarios": "scenarios.yaml",
    })
    assert "isError" not in result
    data = result["structuredContent"]
    assert json.loads(result["content"][0]["text"]) == data
    assert [row["scenario"] for row in data["scenarios"]] == ["base", "Upside", "Cost shock"]
    assert data["scenarios"][0]["ending_cash"] == 16000.0
    assert data["scenarios"][0]["min_week"] == 7
    assert data["scenarios"][1]["ending_cash"] == 196000.0
    assert data["scenarios"][1]["first_negative_week"] is None
    assert data["scenarios"][2]["ending_cash"] == -34000.0
    wb = load_workbook(folder / "out/cash13.xlsx")
    assert wb.sheetnames == ["Forecast", "Scenarios"]
    ws = wb["Scenarios"]
    assert [ws.cell(row=r, column=1).value for r in range(2, 5)] == ["base", "Upside", "Cost shock"]
    assert ws.cell(row=2, column=6).value == 16000.0
    assert ws.cell(row=3, column=4).value is None


def test_cash13_tool_combines_export_and_scenarios(folder):
    data_dir = ROOT / "examples/lumbridge-services/data"
    for name in ("xero_bs.csv", "aged-receivables.csv", "aged-payables.csv"):
        shutil.copy(data_dir / name, folder / name)
    (folder / "scenarios.yaml").write_text(
        "scenarios:\n"
        "  - name: Opening lift\n"
        "    opening_cash: 40000\n",
        encoding="utf-8",
    )
    result = _call(folder, "cash13_workbook", {
        "config": "derived.yaml",
        "out": "lumbridge.xlsx",
        "scenarios": "scenarios.yaml",
        "export": EXPORT,
    })
    assert "isError" not in result
    content = result["structuredContent"]
    assert content["derived"]["opening_cash"] == 30000
    assert [r["scenario"] for r in content["scenarios"]] == ["base", "Opening lift"]
    assert content["scenarios"][1]["ending_cash"] == 75200.0


def test_cash13_tool_writes_workbook_with_eight_scenarios(folder):
    (folder / "eight.yaml").write_text(
        "scenarios:\n" + "".join(f"  - name: s{i}\n" for i in range(1, 9)),
        encoding="utf-8",
    )
    result = _call(folder, "cash13_workbook", {
        "config": "cash13.yaml", "out": "eight.xlsx", "scenarios": "eight.yaml",
    })
    assert "isError" not in result
    assert [r["scenario"] for r in result["structuredContent"]["scenarios"]] == [
        "base", *(f"s{i}" for i in range(1, 9)),
    ]
    assert (folder / "eight.xlsx").is_file()


@pytest.mark.parametrize(
    ("scenarios_value", "body", "message"),
    [
        ("../scenarios.yaml", None, "leaves the server folder"),
        ("/etc/passwd", None, "must be relative"),
        ("", None, "non-empty path"),
        (None, None, "non-empty path"),
        ("missing.yaml", None, "missing.yaml"),
        (
            "scenarios.yaml",
            "scenarios:\n" + "".join(f"  - name: s{i}\n" for i in range(9)),
            "at most 8",
        ),
        ("scenarios.yaml", "scenarios:\n  - name: ''\n", "empty"),
        ("scenarios.yaml", "scenarios:\n  - name: a\n    opening_cash: .nan\n", "opening_cash"),
        ("scenarios.yaml", "scenarios:\n  - name: a\n    extra_receipts:\n      14: 100\n", "at most 13"),
    ],
)
def test_cash13_tool_refuses_bad_scenarios_paths_and_payloads(folder, scenarios_value, body, message):
    if body is not None:
        (folder / "scenarios.yaml").write_text(body, encoding="utf-8")
    result = _call(folder, "cash13_workbook", {
        "config": "cash13.yaml", "out": "out.xlsx", "scenarios": scenarios_value,
    })
    assert result["isError"] is True
    assert message in result["content"][0]["text"]
    assert not (folder / "out.xlsx").exists()


def test_cash13_tool_refuses_to_overwrite_scenarios_file(folder):
    (folder / "scenarios.xlsx").write_text("scenarios: []\n", encoding="utf-8")
    for out_arg in ("scenarios.xlsx", "sub/../scenarios.xlsx"):
        result = _call(folder, "cash13_workbook", {
            "config": "cash13.yaml", "out": out_arg, "scenarios": "scenarios.xlsx",
        })
        assert result["isError"] is True
        assert "overwrite" in result["content"][0]["text"]
        assert (folder / "scenarios.xlsx").read_text(encoding="utf-8") == "scenarios: []\n"


def test_cash13_tool_invalid_scenarios_with_export_writes_no_derived_config(folder):
    data_dir = ROOT / "examples/lumbridge-services/data"
    for name in ("xero_bs.csv", "aged-receivables.csv", "aged-payables.csv"):
        shutil.copy(data_dir / name, folder / name)
    (folder / "scenarios.yaml").write_text(
        "scenarios:\n  - name: Bad\n    extra_receipts:\n      14: 100\n",
        encoding="utf-8",
    )
    failed = _call(folder, "cash13_workbook", {
        "config": "derived/cash13.yaml", "out": "lumbridge.xlsx",
        "scenarios": "scenarios.yaml", "export": EXPORT,
    })
    assert failed["isError"] is True
    assert "at most 13" in failed["content"][0]["text"]
    assert not (folder / "derived").exists()
    assert not (folder / "lumbridge.xlsx").exists()

    (folder / "scenarios.yaml").write_text(
        "scenarios:\n  - name: Opening lift\n    opening_cash: 40000\n",
        encoding="utf-8",
    )
    retried = _call(folder, "cash13_workbook", {
        "config": "derived/cash13.yaml", "out": "lumbridge.xlsx",
        "scenarios": "scenarios.yaml", "export": EXPORT,
    })
    assert "isError" not in retried
    assert (folder / "derived/cash13.yaml").exists()
    assert retried["structuredContent"]["scenarios"][1]["ending_cash"] == 75200.0


def test_cash13_tool_workbook_export_failure_rolls_back_derived_config(folder, monkeypatch):
    data_dir = ROOT / "examples/lumbridge-services/data"
    for name in ("xero_bs.csv", "aged-receivables.csv", "aged-payables.csv"):
        shutil.copy(data_dir / name, folder / name)
    def fail_export(*_args, **_kwargs):
        raise OSError("workbook locked")

    with monkeypatch.context() as mp:
        mp.setattr("pyfpa.mcp_server.forecast_to_excel", fail_export)
        failed = _call(folder, "cash13_workbook", {
            "config": "derived/cash13.yaml", "out": "lumbridge.xlsx", "export": EXPORT,
        })
    assert failed["isError"] is True
    assert "workbook locked" in failed["content"][0]["text"]
    assert not (folder / "derived/cash13.yaml").exists()
    assert not (folder / "lumbridge.xlsx").exists()

    retried = _call(folder, "cash13_workbook", {
        "config": "derived/cash13.yaml", "out": "lumbridge.xlsx", "export": EXPORT,
    })
    assert "isError" not in retried
    assert (folder / "derived/cash13.yaml").exists()
    assert (folder / "lumbridge.xlsx").exists()

    with monkeypatch.context() as mp:
        mp.setattr("pyfpa.mcp_server.forecast_to_excel", fail_export)
        existing_failed = _call(folder, "cash13_workbook", {
            "config": "derived/cash13.yaml", "out": "lumbridge2.xlsx",
        })
    assert existing_failed["isError"] is True
    assert (folder / "derived/cash13.yaml").exists()
