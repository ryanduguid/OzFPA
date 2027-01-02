"""Local stdio MCP server over the package's own forecast and variance functions.

``openfpa mcp-serve <folder>`` reads newline-delimited JSON-RPC 2.0 messages
from stdin and writes one response per request to stdout. It opens no network
listener, and every path a tool reads or writes must resolve inside the folder
the caller named when starting it.
"""
from __future__ import annotations

import json
import math
import os
from collections.abc import Callable, Mapping
from datetime import date
from importlib.metadata import PackageNotFoundError, version
from pathlib import Path
from typing import Any, Literal, TextIO, TypedDict

import yaml

from pyfpa.analysis.reconcile import comparison_rows
from pyfpa.cash13.backtest import backtest_receivables_report
from pyfpa.cash13.exports import cash13_config_from_exports, write_cash13_config
from pyfpa.cash13.forecast import cash13_forecast
from pyfpa.cash13.runway import runway_summary
from pyfpa.cash13.scenarios import compare_scenarios, comparison_records
from pyfpa.cash13.schemas import Cash13Config
from pyfpa.io.atomic import refuse_existing
from pyfpa.io.loaders import load_cash13_config, load_cash13_scenarios
from pyfpa.io.reporting import forecast_to_excel

# Revisions that open with the initialize handshake; the first is offered when a
# client asks for one this server does not know.
PROTOCOL_VERSIONS = ("2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05")
# Revisions without a handshake: each request names its version in _meta.
MODERN_VERSIONS = ("2026-07-28",)
SUPPORTED_VERSIONS = MODERN_VERSIONS + PROTOCOL_VERSIONS
_VERSION_KEY = "io.modelcontextprotocol/protocolVersion"

_PARSE_ERROR = -32700
_INVALID_REQUEST = -32600
_METHOD_NOT_FOUND = -32601
_INVALID_PARAMS = -32602
_INTERNAL_ERROR = -32603
_UNSUPPORTED_PROTOCOL_VERSION = -32022


type _Arguments = Mapping[str, object]
type _Id = str | int


class _Success(TypedDict):
    jsonrpc: Literal["2.0"]
    id: _Id
    result: dict[str, object]


class _Failure(TypedDict):
    jsonrpc: Literal["2.0"]
    id: _Id | None
    error: dict[str, object]


type _Reply = _Success | _Failure


class ToolError(ValueError):
    """A tool refused its arguments; reported to the caller as a tool error."""


def _server_version() -> str:
    try:
        return version("au-fpa-pack")
    except PackageNotFoundError:
        return "source"


def confined_path(root: Path, relative: object, *, label: str) -> Path:
    """Resolve ``relative`` under ``root``, refusing anything that lands outside it.

    The path is resolved first, so ``..`` segments and symbolic links are
    judged by where they lead, not how they are spelt.
    """
    if not isinstance(relative, str) or not relative:
        raise ToolError(f"{label} must be a non-empty path relative to the server folder")
    candidate = Path(relative)
    if candidate.is_absolute() or candidate.drive or candidate.root:
        raise ToolError(f"{label} must be relative to the server folder, not {relative!r}")
    resolved = (root / candidate).resolve()
    if not resolved.is_relative_to(root):
        raise ToolError(f"{label} {relative!r} leaves the server folder")
    return resolved


def _account_names(export: _Arguments, key: str, *, required: bool) -> list[str]:
    names = export.get(key, [])
    if (not isinstance(names, list) or not all(isinstance(name, str) and name for name in names)
            or (required and not names)):
        raise ToolError(f"export.{key} must be a list of account codes or names")
    return names


def _flag(arguments: _Arguments, key: str, *, prefix: str = "") -> bool:
    value = arguments.get(key, False)
    if not isinstance(value, bool):
        raise ToolError(f"{prefix}{key} must be a boolean")
    return value


def _weeks(arguments: _Arguments, error: str) -> int:
    weeks = arguments.get("weeks", 13)
    if isinstance(weeks, bool) or not isinstance(weeks, int):
        raise ToolError(error)
    return weeks


def _optional_schedule_list(export: _Arguments, key: str) -> list[Any] | None:
    if key not in export:
        return None
    value = export[key]
    if not isinstance(value, list):
        raise ToolError(f"export.{key} must be a list of schedule objects")
    return value


def _check_keys(arguments: _Arguments, properties: _Arguments, error: str) -> None:
    if unknown := sorted(arguments.keys() - properties.keys()):
        raise ToolError(f"{error}: {unknown}")


def _derive_config(root: Path, config: Path, out: Path, export: object) -> tuple[Cash13Config, dict[str, Any]]:
    """Derive the config from the export files without writing ``config`` yet."""
    if not isinstance(export, dict):
        raise ToolError("export must be an object")
    _check_keys(export, _EXPORT_PROPERTIES, "export has unknown keys")
    if config.exists():
        raise FileExistsError(f"config already exists: {config.name}")
    window_start = _export_date(export, "window_start")
    balance_sheet_date = _export_date(export, "balance_sheet_date") if "balance_sheet_date" in export else None
    weeks = _weeks(export, "export.weeks must be a whole number")
    file_inputs = {
        key: confined_path(root, export[key], label=f"export.{key}")
        for key in ("receivables", "payables", "paid_invoices", "paid_receipts")
        if key in export
    }
    balance_sheet = confined_path(root, export.get("balance_sheet"), label="export.balance_sheet")
    sources = (balance_sheet, *file_inputs.values())
    if any(out == src or (out.exists() and src.exists() and os.path.samefile(out, src)) for src in sources):
        raise ToolError("out must not overwrite an export file")
    return cash13_config_from_exports(
        balance_sheet=balance_sheet,
        bank_accounts=_account_names(export, "bank_accounts", required=True),
        bas_accounts=_account_names(export, "bas_accounts", required=False),
        paygw_accounts=_account_names(export, "paygw_accounts", required=False),
        receivables_accounts=_account_names(export, "receivables_accounts", required=False),
        payables_accounts=_account_names(export, "payables_accounts", required=False),
        window_start=window_start,
        weeks=weeks,
        balance_sheet_date=balance_sheet_date,
        bas_cycle=export.get("bas_cycle", "quarterly"),
        lodgment_channel=export.get("lodgment_channel", "original"),
        december_agent_date=_flag(export, "december_agent_date", prefix="export."),
        paygw_withholder=export.get("paygw_withholder"),
        deferred_bas_payer=_flag(export, "deferred_bas_payer", prefix="export."),
        payroll=_optional_schedule_list(export, "payroll"),
        loans=_optional_schedule_list(export, "loans"),
        **file_inputs,
    )


def _export_date(export: _Arguments, key: str) -> date:
    try:
        raw = export.get(key)
        return date.fromisoformat(raw if isinstance(raw, str) else "")
    except (TypeError, ValueError):
        raise ToolError(f"export.{key} must be a YYYY-MM-DD date") from None


def _cash13_workbook(root: Path, arguments: _Arguments) -> dict[str, object]:
    config = confined_path(root, arguments.get("config"), label="config")
    out = confined_path(root, arguments.get("out"), label="out")
    if out.suffix.lower() != ".xlsx":
        raise ToolError("out must name an .xlsx file")
    if out == config:
        raise ToolError("out must not overwrite the configuration")
    scenarios_path = (confined_path(root, arguments["scenarios"], label="scenarios")
                      if "scenarios" in arguments else None)
    if out == scenarios_path:
        raise ToolError("out must not overwrite the scenarios file")
    overwrite = _flag(arguments, "overwrite")
    cfg, derived = (_derive_config(root, config, out, arguments["export"])
                    if "export" in arguments else (load_cash13_config(config), None))
    refuse_existing(out, overwrite, "overwrite: true")
    weekly = cash13_forecast(cfg)
    table = None if scenarios_path is None else compare_scenarios(cfg, load_cash13_scenarios(scenarios_path))
    if derived is not None:
        config.parent.mkdir(parents=True, exist_ok=True)
        write_cash13_config(config, cfg, derived["assumptions"])
    try:
        out.parent.mkdir(parents=True, exist_ok=True)
        forecast_to_excel(weekly, out, table, overwrite=overwrite, notes=cfg.notes, cash13_config=cfg)
    except Exception:
        if derived is not None:
            config.unlink(missing_ok=True)
        raise
    result = {
        "workbook": out.relative_to(root).as_posix(),
        "weeks": cfg.weeks,
        "closing_cash": float(weekly["ending_cash"].iloc[-1]),
        "runway": runway_summary(weekly, cfg.headroom_buffer, min_liquidity=cfg.min_liquidity),
    }
    if derived is not None:
        result["derived"] = derived
    if table is not None:
        result["scenarios"] = comparison_records(table)
    if cfg.notes:
        result["notes"] = cfg.notes
    return result


def _cash13_backtest(root: Path, arguments: _Arguments) -> Mapping[str, object]:
    paid_invoices = confined_path(root, arguments.get("paid_invoices"), label="paid_invoices")
    paid_receipts = confined_path(root, arguments.get("paid_receipts"), label="paid_receipts")
    raw_dates = arguments.get("as_of_dates")
    try:
        if not isinstance(raw_dates, list):
            raise TypeError
        as_of_dates = [date.fromisoformat(raw) for raw in raw_dates]
    except (TypeError, ValueError):
        raise ToolError("as_of_dates must be a list of YYYY-MM-DD dates") from None
    weeks = _weeks(arguments, "weeks must be a whole number from 1 to 52")
    return backtest_receivables_report(paid_invoices, paid_receipts, as_of_dates, weeks=weeks)


def _amounts(arguments: _Arguments, key: str) -> dict[str, float]:
    values = arguments.get(key)
    if not isinstance(values, dict):
        raise ToolError(f"{key} must be an object of line name to amount")
    for line, amount in values.items():
        if isinstance(amount, bool) or not isinstance(amount, (int, float)):
            raise ToolError(f"{key} line {line!r} must be a number")
    return {str(line): float(amount) for line, amount in values.items()}


class _Line(TypedDict):
    line: str
    model: float
    actual: float
    variance: float
    variance_pct: float | None
    within_tolerance: bool


def _variance_summary(root: Path, arguments: _Arguments) -> dict[str, object]:
    tolerance = arguments.get("tolerance", 0.01)
    if isinstance(tolerance, bool) or not isinstance(tolerance, (int, float)) \
            or not 0 <= tolerance < math.inf:
        raise ToolError("tolerance must be a finite number, not negative")
    labels, rows = comparison_rows(_amounts(arguments, "model"), _amounts(arguments, "actual"), float(tolerance))
    lines = {
        line: _Line(line=line, model=m, actual=a, variance=v, variance_pct=None if math.isnan(pct) else pct,
                    within_tolerance=within)
        for line, (m, a, v, pct, within) in zip(labels, rows, strict=True)
    }
    return {
        "tolerance": float(tolerance),
        "lines": list(lines.values()),
        "outside_tolerance": [name for name, row in lines.items() if not row["within_tolerance"]],
        "largest_variance_line": max(lines, key=lambda name: abs(lines[name]["variance"]), default=None),
        "net_variance": sum(row["variance"] for row in lines.values()),
    }


class _InputSchema(TypedDict):
    type: Literal["object"]
    properties: dict[str, object]
    required: list[str]
    additionalProperties: Literal[False]


class _Tool(TypedDict):
    name: str
    title: str
    description: str
    inputSchema: _InputSchema
    annotations: dict[str, bool]


def _schema(required: list[str], **properties: object) -> _InputSchema:
    return {"type": "object", "properties": properties, "required": required, "additionalProperties": False}


_PATH = {"type": "string", "description": "Path relative to the server folder."}
_AMOUNTS = {"type": "object", "additionalProperties": {"type": "number"}}
_NAMES = {"type": "array", "items": {"type": "string", "minLength": 1}}
_PAYROLL_ITEM = _schema(
    ["name", "net_wages", "super_guarantee", "cadence", "first_payday"],
    name={"type": "string", "minLength": 1},
    net_wages={"type": "number", "minimum": 0},
    super_guarantee={"type": "number", "minimum": 0},
    payg_withholding={"type": "number", "minimum": 0, "default": 0},
    cadence={"type": "string", "enum": ["weekly", "biweekly", "monthly"]},
    first_payday={"type": "string", "format": "date"},
    end_date={"type": "string", "format": "date"},
    clearing_house_business_days={"type": "integer", "minimum": 0, "default": 0},
    payday_super_kind={"type": "string", "enum": ["usual", "initial_contribution"], "default": "usual"},
)
_LOAN_ITEM = _schema(
    ["name", "amount", "recurrence", "first_payment_date"],
    name={"type": "string", "minLength": 1},
    amount={"type": "number", "exclusiveMinimum": 0},
    recurrence={"type": "string", "enum": ["weekly", "biweekly", "monthly", "quarterly"]},
    first_payment_date={"type": "string", "format": "date"},
    end_date={"type": "string", "format": "date"},
)
_EXPORT_PROPERTIES = {
    "balance_sheet": _PATH,
    "bank_accounts": {**_NAMES, "minItems": 1, "description": "Bank account codes or names to sum."},
    "window_start": {"type": "string", "format": "date",
                     "description": "First day of week 1; the balance sheet is as at the day before."},
    "balance_sheet_date": {"type": "string", "format": "date",
                           "description": "The date a flat Code,Account,Amount balance sheet is as at; "
                                          "the report layout prints its own."},
    "receivables": _PATH,
    "payables": _PATH,
    "receivables_accounts": {**_NAMES, "description": "Receivables control account codes or names to compare with the receivables export."},
    "payables_accounts": {**_NAMES, "description": "Payables control account codes or names to compare with the payables export."},
    "paid_invoices": _PATH,
    "paid_receipts": _PATH,
    "bas_accounts": {**_NAMES, "description": "GST and PAYG liability account codes or names."},
    "bas_cycle": {"type": "string", "enum": ["quarterly", "monthly"], "default": "quarterly"},
    "lodgment_channel": {"type": "string", "enum": ["original", "online", "agent"], "default": "original"},
    "december_agent_date": {"type": "boolean", "default": False},
    "paygw_accounts": {**_NAMES, "description": "Opening PAYG withholding account codes or names, disjoint from bas_accounts."},
    "paygw_withholder": {"type": "string", "enum": ["small", "medium"]},
    "deferred_bas_payer": {"type": "boolean", "default": False},
    "payroll": {"type": "array", "items": _PAYROLL_ITEM},
    "loans": {"type": "array", "items": _LOAN_ITEM},
    "weeks": {"type": "integer", "minimum": 1, "maximum": 52, "default": 13},
}
_EXPORT = {
    "type": "object",
    "description": "Derive the config from accounting exports before building the workbook.",
    "properties": _EXPORT_PROPERTIES,
    "required": ["balance_sheet", "bank_accounts", "window_start"],
    "additionalProperties": False,
}
type _Handler = Callable[[Path, _Arguments], Mapping[str, object]]


_TOOLS: tuple[tuple[_Tool, _Handler], ...] = (
    (_Tool(
        name="cash13_workbook", title="13-week cash flow workbook",
        description=(
            "Build the 13-week direct-method cash flow from a Cash13Config YAML file and write it to an .xlsx "
            "workbook; returns the cash trough, closing cash and the weeks below zero. With scenarios (a YAML file "
            "of up to 8 named scenarios, each overriding flows, extra weekly receipts or payments and opening "
            "cash), also add a Scenarios sheet and return each scenario beside the base with its closing cash and "
            "lowest week. With export, first derive the config file (which must not exist yet) from a balance "
            "sheet export and optional aged receivables and payables exports, and return the derivation's "
            "assumptions. The balance sheet must be as at the day before window_start: the date it prints, or "
            "balance_sheet_date for a flat file, which prints none. An existing workbook at out is refused unless "
            "overwrite is true."
        ),
        inputSchema=_schema(
            ["config", "out"],
            config=_PATH, out=_PATH, export=_EXPORT, scenarios=_PATH,
            overwrite={"type": "boolean", "default": False,
                       "description": "Replace an existing workbook at out."},
        ),
        annotations={"readOnlyHint": False, "destructiveHint": True, "openWorldHint": False},
    ), _cash13_workbook),
    (_Tool(
        name="cash13_backtest", title="13-week receipts backtest",
        description=(
            "Score predicted receipt timing against due dates at historical cutoffs. Reads a paid invoices CSV "
            "(invoice, customer, issued_on, due_on, amount) and a paid receipts CSV (invoice, received_on, "
            "amount); at each as_of date, invoices open then are predicted from history cleared before it and "
            "compared with when they were paid. Returns, for predicted_receipts and the due_date baseline, the "
            "error in days and the weekly cash error, and each week's actual, predicted and due-date amounts. "
            "Writes nothing."
        ),
        inputSchema=_schema(
            ["paid_invoices", "paid_receipts", "as_of_dates"],
            paid_invoices=_PATH, paid_receipts=_PATH,
            as_of_dates={"type": "array", "items": {"type": "string", "format": "date"},
                         "minItems": 1, "uniqueItems": True},
            weeks={"type": "integer", "minimum": 1, "maximum": 52, "default": 13},
        ),
        annotations={"readOnlyHint": True, "openWorldHint": False},
    ), _cash13_backtest),
    (_Tool(
        name="variance_summary", title="Variance summary",
        description=(
            "Compare modelled and actual amounts line by line: variance is model less actual, its percentage is of "
            "the absolute actual, and each line is within tolerance or not. Both objects must name the same lines."
        ),
        inputSchema=_schema(
            ["model", "actual"],
            model=_AMOUNTS, actual=_AMOUNTS,
            tolerance={"type": "number", "minimum": 0, "default": 0.01},
        ),
        annotations={"readOnlyHint": True, "openWorldHint": False},
    ), _variance_summary),
)
TOOLS = {spec["name"]: (spec, handler) for spec, handler in _TOOLS}


def _success(message_id: _Id, **result: object) -> _Success:
    return {"jsonrpc": "2.0", "id": message_id, "result": result}


def _error(message_id: _Id | None, code: int, message: str) -> _Failure:
    return {"jsonrpc": "2.0", "id": message_id, "error": {"code": code, "message": message}}


def _error_text(root: Path, exc: BaseException) -> str:
    """The failure as text, naming a file by its path in the server folder, never the folder's absolute path."""
    if not isinstance(exc, OSError) or exc.filename is None:
        return str(exc)
    path = Path(os.fsdecode(exc.filename))
    shown = path.relative_to(root).as_posix() if path.is_relative_to(root) else path.name
    return f"{exc.strerror or 'cannot open file'}: {shown}"


def _call_tool(root: Path, message_id: _Id, params: _Arguments) -> _Reply:
    name = params.get("name")
    if not isinstance(name, str) or name not in TOOLS:
        return _error(message_id, _INVALID_PARAMS, f"unknown tool: {name!r}")
    arguments = params.get("arguments", {})
    if not isinstance(arguments, dict):
        return _error(message_id, _INVALID_PARAMS, "arguments must be an object")
    spec, tool = TOOLS[name]
    try:
        _check_keys(arguments, spec["inputSchema"]["properties"], "arguments have unknown keys")
        result = tool(root, arguments)
        # A result JSON cannot carry (a total that overflowed to infinity) is a tool failure too.
        text = json.dumps(result, allow_nan=False)
    except (ValueError, OverflowError, OSError, RecursionError, yaml.YAMLError) as exc:
        # Tool failures go back as results the model can read and act on.
        return _success(message_id, content=[{"type": "text", "text": _error_text(root, exc)}], isError=True)
    return _success(message_id, content=[{"type": "text", "text": text}], structuredContent=result)


def _request_id(message: object) -> _Id | None:
    """The message's id when it is one MCP allows (a string or an integer), else None."""
    found = message.get("id") if isinstance(message, dict) else None
    return found if isinstance(found, (str, int)) and not isinstance(found, bool) else None


def handle(root: Path, message: object) -> _Reply | None:
    """Answer one decoded JSON-RPC message; notifications get no answer."""
    message_id = _request_id(message)
    if not isinstance(message, dict) or message.get("jsonrpc") != "2.0" \
            or not isinstance(method := message.get("method"), str):
        return _error(message_id, _INVALID_REQUEST, "not a JSON-RPC 2.0 request")
    if "id" not in message:
        return None
    if message_id is None:
        return _error(None, _INVALID_REQUEST, "id must be a string or an integer")
    params = message.get("params", {})
    if not isinstance(params, dict):
        return _error(message_id, _INVALID_PARAMS, "params must be an object")
    meta = params.get("_meta")
    asked = meta.get(_VERSION_KEY) if isinstance(meta, dict) else None
    if asked is not None and asked not in SUPPORTED_VERSIONS:
        refusal = _error(message_id, _UNSUPPORTED_PROTOCOL_VERSION, "Unsupported protocol version")
        refusal["error"]["data"] = {"supported": list(SUPPORTED_VERSIONS), "requested": str(asked)}
        return refusal
    reply = _answer(root, message_id, method, params)
    if "error" not in reply and (asked in MODERN_VERSIONS or method == "server/discover"):
        reply["result"]["resultType"] = "complete"
        if method in ("server/discover", "tools/list"):
            # Nothing here depends on the caller, and an upgrade may change it.
            reply["result"].update(ttlMs=0, cacheScope="public")
    return reply


def _answer(root: Path, message_id: _Id, method: str, params: _Arguments) -> _Reply:
    if method == "server/discover":
        return _success(message_id, supportedVersions=list(SUPPORTED_VERSIONS), capabilities={"tools": {}},
                        _meta={"io.modelcontextprotocol/serverInfo": {"name": "openfpa", "version": _server_version()}})
    if method == "initialize":
        asked = params.get("protocolVersion")
        return _success(message_id, protocolVersion=asked if asked in PROTOCOL_VERSIONS else PROTOCOL_VERSIONS[0],
                        capabilities={"tools": {}}, serverInfo={"name": "openfpa", "version": _server_version()})
    if method == "ping":
        return _success(message_id)
    if method == "tools/list":
        return _success(message_id, tools=[spec for spec, _ in TOOLS.values()])
    if method == "tools/call":
        return _call_tool(root, message_id, params)
    return _error(message_id, _METHOD_NOT_FOUND, f"method not found: {method}")


def _finite(text: str) -> float:
    """Reject non-finite literals and numbers that overflow, such as 1e400."""
    value = float(text)
    if not math.isfinite(value):
        raise ValueError(f"number out of range: {text}")
    return value


def serve(root: str | Path, stdin: TextIO, stdout: TextIO) -> None:
    """Answer messages from ``stdin`` until it closes, confined to ``root``."""
    folder = Path(root).expanduser().resolve()
    if not folder.is_dir():
        raise ValueError(f"server folder does not exist: {folder}")
    for raw in stdin:
        if not raw.strip():
            continue
        try:
            # Bytes that were not UTF-8 (surrogates fail to encode), bad JSON, a
            # non-finite number, an integer past Python's digit limit or nesting
            # past the recursion limit.
            raw.encode("utf-8")
            message = json.loads(raw, parse_float=_finite, parse_constant=_finite)
        except (ValueError, RecursionError):
            line = json.dumps(_error(None, _PARSE_ERROR, "message is not valid JSON"))
        else:
            try:
                reply = handle(folder, message)
                if reply is None:
                    continue
                line = json.dumps(reply, allow_nan=False)
            except Exception as exc:
                # One message must not end the session: answer it as an internal error.
                line = json.dumps(_error(_request_id(message), _INTERNAL_ERROR, f"internal error: {exc}"))
        stdout.write(line + "\n")
        stdout.flush()
