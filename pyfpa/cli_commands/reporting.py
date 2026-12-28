from __future__ import annotations

import argparse
import hashlib
import io
import sys
from datetime import date
from pathlib import Path
from typing import cast

import yaml

from pyfpa.cli_helpers import _failure, _require_initialized, _root, _success
from pyfpa.io.atomic import refuse_existing, staged_output
from pyfpa.memory.workspace import Workspace


def command_model_assumptions(args: argparse.Namespace) -> int:
    from pyfpa.analysis.assumptions import assumption_report
    from pyfpa.config.loader import config_from_bytes

    root = Workspace.open(args.path).root
    if (failure := _require_initialized('model-assumptions', args, 'reviewing model assumptions')) is not None:
        return failure
    try:
        paths = [Path(args.config)] + ([Path(args.previous_config)] if args.previous_config else [])
        # Each file is read once, so its digest describes exactly the bytes that were parsed.
        original = [path.read_bytes() for path in paths]
        configs = [config_from_bytes(raw) for raw in original]
        report = assumption_report(configs[0], configs[1] if len(configs) == 2 else None)
        report['config_sha256'] = hashlib.sha256(original[0]).hexdigest()
        report['previous_config_sha256'] = hashlib.sha256(original[1]).hexdigest() if len(original) == 2 else None
    except (OSError, ValueError, RecursionError, yaml.YAMLError) as exc:
        return _failure('model-assumptions', root, 'invalid_config', str(exc))
    return _success('model-assumptions', root, report)


def command_model_export(args: argparse.Namespace) -> int:
    from pyfpa.config.loader import load_config
    from pyfpa.excel.model_workbook import model_to_excel

    opened = Workspace.open(args.path)
    root = opened.root
    if (failure := _require_initialized("model-export", args, "exporting a model workbook")) is not None:
        return failure
    try:
        cfg = load_config(args.config)
    except Exception as exc:
        return _failure("model-export", root, "invalid_config", str(exc))
    try:
        out_path = _root(args.out)
        if out_path.suffix.lower() != ".xlsx":
            raise ValueError("model export requires an .xlsx output path")
        if out_path.exists() and out_path.samefile(args.config):
            raise ValueError("model export must not overwrite the source configuration")
        refuse_existing(out_path, args.overwrite)
        # The configuration file's own modification date is when the inputs last changed.
        inputs_updated = date.fromtimestamp(Path(args.config).stat().st_mtime)
        model_to_excel(cfg, out_path, inputs_updated=inputs_updated, overwrite=args.overwrite)
    except Exception as exc:
        return _failure("model-export", root, "export_failed", str(exc))
    return _success(
        "model-export",
        root,
        {
            "workbook_path": str(out_path),
            "sheets": ["Assumptions", "Model", "Checks"],
            "config": str(args.config),
            "inputs_updated": inputs_updated.isoformat(),
            "entity": cfg.name,
        },
    )


def command_cash13_from_export(args: argparse.Namespace) -> int:
    from pyfpa.cash13.exports import cash13_config_from_exports, write_cash13_config

    root = _root(args.path)
    try:
        config, summary = cash13_config_from_exports(
            balance_sheet=args.balance_sheet,
            bank_accounts=args.bank_account,
            window_start=args.window_start,
            receivables=args.receivables,
            payables=args.payables,
            bas_accounts=args.bas_account,
            weeks=args.weeks,
            balance_sheet_date=args.balance_sheet_date,
            bas_cycle=args.bas_cycle,
            lodgment_channel=args.lodgment_channel,
            december_agent_date=args.december_agent_date,
            paygw_accounts=args.paygw_account,
            paygw_withholder=args.paygw_withholder,
            deferred_bas_payer=args.deferred_bas_payer,
            payroll=args.payroll,
            loans=args.loans,
            paid_invoices=args.paid_invoices,
            paid_receipts=args.paid_receipts,
            receivables_accounts=args.receivables_account,
            payables_accounts=args.payables_account,
        )
        write_cash13_config(args.out, config, summary["assumptions"])
    except (OSError, ValueError, OverflowError, yaml.YAMLError) as exc:
        return _failure("cash13-from-export", root, "invalid_export", str(exc))
    return _success("cash13-from-export", root, {"config_path": str(_root(args.out)), **summary})


def command_cash13(args: argparse.Namespace) -> int:
    from pyfpa.cash13.forecast import cash13_forecast
    from pyfpa.cash13.runway import runway_summary
    from pyfpa.cash13.scenarios import compare_scenarios, comparison_records
    from pyfpa.io.loaders import load_cash13_config, load_cash13_scenarios
    from pyfpa.io.reporting import forecast_to_excel

    root = _root(args.path)
    try:
        out = _root(args.out)
        if out.suffix.lower() != ".xlsx":
            raise ValueError("the workbook must be an .xlsx path")
        if out.exists() and out.samefile(args.config):
            raise ValueError("the workbook must not overwrite the configuration")
        if args.scenarios is not None and out.exists() and out.samefile(args.scenarios):
            raise ValueError("the workbook must not overwrite the scenarios file")
        refuse_existing(out, args.overwrite)
        cfg = load_cash13_config(args.config)
        weekly = cash13_forecast(cfg)
        table = None if args.scenarios is None else compare_scenarios(cfg, load_cash13_scenarios(args.scenarios))
        out.parent.mkdir(parents=True, exist_ok=True)
        forecast_to_excel(weekly, out, table, overwrite=args.overwrite, notes=cfg.notes, cash13_config=cfg)
    except (OSError, ValueError, OverflowError, RecursionError, yaml.YAMLError) as exc:
        return _failure("cash13", root, "invalid_cash13", str(exc))
    data = {"workbook_path": str(out), "weeks": cfg.weeks, "closing_cash": float(weekly["ending_cash"].iloc[-1]),
            "runway": runway_summary(weekly, cfg.headroom_buffer, min_liquidity=cfg.min_liquidity)}
    if table is not None:
        data["scenarios"] = comparison_records(table)
    if cfg.notes:
        data["notes"] = cfg.notes
    return _success("cash13", root, data)


def command_cash13_briefing(args: argparse.Namespace) -> int:
    from pyfpa.cash13.briefing import cash13_briefing_html
    from pyfpa.cash13.forecast import cash13_forecast
    from pyfpa.cash13.runway import runway_summary
    from pyfpa.io.loaders import load_cash13_config
    from pyfpa.mcp_server import _error_text

    root = _root(args.path)
    out = _root(args.out)
    try:
        if out.suffix.lower() != ".html":
            raise ValueError("the briefing must be an .html path")
        refuse_existing(out, args.overwrite)
        if out.exists() and out.samefile(args.config):
            raise ValueError("the briefing must not overwrite the configuration")
        cfg = load_cash13_config(args.config)
        weekly = cash13_forecast(cfg)
        runway = runway_summary(weekly, cfg.headroom_buffer, min_liquidity=cfg.min_liquidity)
        page = cash13_briefing_html(cfg, weekly, runway, title=args.title).encode("utf-8")
        out.parent.mkdir(parents=True, exist_ok=True)
        with staged_output(out, overwrite=args.overwrite) as staged:
            staged.write_bytes(page)
    except (OSError, ValueError, OverflowError, RecursionError, yaml.YAMLError) as exc:
        # Name a file by its path in the folder, or its name, never the absolute path.
        return _failure("cash13-briefing", root, "invalid_cash13", _error_text(root, exc))
    return _success("cash13-briefing", root, {"briefing_path": str(out), "weeks": cfg.weeks,
                                              "closing_cash": float(weekly["ending_cash"].iloc[-1]),
                                              "runway": runway})


def command_cash13_backtest(args: argparse.Namespace) -> int:
    from pyfpa.cash13.backtest import backtest_receivables_report

    root = _root(args.path)
    try:
        data = backtest_receivables_report(args.paid_invoices, args.paid_receipts, args.as_of, weeks=args.weeks)
    except (OSError, ValueError, OverflowError) as exc:
        return _failure("cash13-backtest", root, "invalid_backtest", str(exc))
    return _success("cash13-backtest", root, data)


def command_mcp_serve(args: argparse.Namespace) -> int:
    """Serve the MCP tools over stdin and stdout until stdin closes."""
    from pyfpa.mcp_server import serve

    root = _root(args.path)
    if not root.is_dir():
        return _failure("mcp-serve", root, "invalid_folder", f"server folder does not exist: {root}")
    # MCP's stdio transport is UTF-8 with bare newlines, whatever the platform's defaults.
    # Undecodable bytes reach serve as surrogates, which it answers as a parse error.
    cast(io.TextIOWrapper, sys.stdin).reconfigure(encoding="utf-8", errors="surrogateescape")
    cast(io.TextIOWrapper, sys.stdout).reconfigure(encoding="utf-8", newline="\n")
    serve(root, sys.stdin, sys.stdout)
    return 0
