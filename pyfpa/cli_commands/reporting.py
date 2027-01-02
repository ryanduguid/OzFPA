# Modified to pass the checked workspace to report commands.

from __future__ import annotations

import argparse
import io
import sys
from datetime import date
from pathlib import Path
from typing import TYPE_CHECKING, cast

from pyfpa.cli_helpers import Register, _failure, _in_workspace, _root, _success

if TYPE_CHECKING:
    from pyfpa.memory.workspace import Workspace


@_in_workspace("model-assumptions", "reviewing model assumptions")
def command_model_assumptions(args: argparse.Namespace, workspace: Workspace) -> int:
    import hashlib

    import yaml

    from pyfpa.analysis.assumptions import assumption_report
    from pyfpa.config.loader import config_from_bytes

    root = workspace.root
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


@_in_workspace("model-export", "exporting a model workbook")
def command_model_export(args: argparse.Namespace, opened: Workspace) -> int:
    from pyfpa.config.loader import load_config
    from pyfpa.excel.model_workbook import model_to_excel
    from pyfpa.io.atomic import refuse_existing

    root = opened.root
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
    import yaml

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
    import yaml

    from pyfpa.cash13.forecast import cash13_forecast
    from pyfpa.cash13.runway import runway_summary
    from pyfpa.cash13.scenarios import compare_scenarios, comparison_records
    from pyfpa.io.atomic import refuse_existing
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
    import yaml

    from pyfpa.cash13.briefing import cash13_briefing_html
    from pyfpa.cash13.forecast import cash13_forecast
    from pyfpa.cash13.runway import runway_summary
    from pyfpa.io.atomic import refuse_existing, staged_output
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


def register(add: Register) -> None:
    cmd = add(
        "model-export", command_model_export,
        "Generate a live-formula Excel workbook from an EntityConfig YAML",
    )
    cmd.add_argument("--config", required=True)
    cmd.add_argument("--out", required=True)
    cmd.add_argument("--overwrite", action="store_true", help="Replace an existing workbook")

    _register_cash_import(add)

    cmd = add(
        "cash13", command_cash13,
        "Write the 13-week cash flow workbook from a Cash13Config YAML, with an optional scenario compare",
    )
    cmd.add_argument("--config", required=True)
    cmd.add_argument("--out", required=True)
    cmd.add_argument("--scenarios", help="YAML with up to 8 named scenarios; adds a side-by-side Scenarios sheet")
    cmd.add_argument("--overwrite", action="store_true", help="Replace an existing workbook")

    cmd = add(
        "cash13-briefing", command_cash13_briefing,
        "Write a single-file HTML briefing of the 13-week cash flow from a Cash13Config YAML",
    )
    cmd.add_argument("--config", required=True)
    cmd.add_argument("--out", required=True, help="The .html file to write")
    cmd.add_argument("--title", default="13-week cash briefing")
    cmd.add_argument("--overwrite", action="store_true", help="Replace an existing briefing")

    cmd = add(
        "cash13-backtest", command_cash13_backtest,
        "Score predicted receipt timing against due dates at historical cutoffs from paid-history CSVs",
    )
    cmd.add_argument("--paid-invoices", required=True, help="CSV of historical paid invoices with due_on")
    cmd.add_argument("--paid-receipts", required=True, help="CSV of historical receipts for paid invoices")
    cmd.add_argument(
        "--as-of", type=date.fromisoformat, action="append", required=True,
        help="A historical cutoff date (YYYY-MM-DD); repeat for each snapshot",
    )
    cmd.add_argument("--weeks", type=int, default=13)

    add(
        "mcp-serve", command_mcp_serve,
        "Serve the 13-week cash flow and variance tools over stdio MCP, confined to the folder",
    )

    cmd = add(
        "model-assumptions", command_model_assumptions,
        "Review effective model assumptions and defaults as JSON",
    )
    cmd.add_argument("--config", required=True)
    cmd.add_argument("--previous-config")


def _register_cash_import(add: Register) -> None:
    cmd = add(
        "cash13-from-export", command_cash13_from_export,
        "Derive a 13-week cash flow config YAML from balance sheet and aged receivables and payables exports",
    )
    cmd.add_argument("--balance-sheet", required=True)
    cmd.add_argument("--bank-account", action="append", required=True)
    cmd.add_argument("--window-start", type=date.fromisoformat, required=True)
    cmd.add_argument(
        "--balance-sheet-date", type=date.fromisoformat,
        help="The date a flat Code,Account,Amount balance sheet is as at; the report layout prints its own",
    )
    cmd.add_argument("--receivables")
    cmd.add_argument("--payables")
    cmd.add_argument(
        "--receivables-account", action="append",
        help="Control account code or name to compare with the aged receivables; repeat for more than one",
    )
    cmd.add_argument(
        "--payables-account", action="append",
        help="Control account code or name to compare with the aged payables; repeat for more than one",
    )
    cmd.add_argument("--bas-account", action="append")
    cmd.add_argument("--bas-cycle", choices=("quarterly", "monthly"), default="quarterly")
    cmd.add_argument("--lodgment-channel", choices=("original", "online", "agent"), default="original")
    cmd.add_argument("--december-agent-date", action="store_true", default=False)
    cmd.add_argument("--paygw-account", action="append")
    cmd.add_argument("--paygw-withholder", choices=("small", "medium"), default=None)
    cmd.add_argument("--deferred-bas-payer", action="store_true", default=False)
    cmd.add_argument("--payroll", help="YAML file containing a list of payroll schedules")
    cmd.add_argument("--loans", help="YAML file containing a list of loan repayment schedules")
    cmd.add_argument("--paid-invoices", help="CSV of historical paid invoices with due_on")
    cmd.add_argument("--paid-receipts", help="CSV of historical receipts for paid invoices")
    cmd.add_argument("--weeks", type=int, default=13)
    cmd.add_argument("--out", required=True)
