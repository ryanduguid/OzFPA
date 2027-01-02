import json
import os
import subprocess
from dataclasses import dataclass
from datetime import date, timedelta
from pathlib import Path
from typing import Any

import pandas as pd
import pytest

from pyfpa.au.calendar import fy_month_range
from pyfpa.backtest.score import score_forecast
from pyfpa.backtest.snapshot import save_snapshot, snapshot_forecast
from pyfpa.cli import main
from pyfpa.config.schemas import (
    Channel,
    DebtInstrument,
    EntityConfig,
    OpeningBalances,
    OpexLine,
    WorkingCapitalConfig,
)
from pyfpa.mcp_server import handle
from pyfpa.memory.connectors import scaffold_connector_bundle
from pyfpa.memory.intake import Intake, next_intake_questions, record_intake_fact
from pyfpa.memory.lineage import MappingRegistry, MappingRule
from pyfpa.models.cashflow import cashflow_from_config
from pyfpa.portfolio.manifest import ClientRef


@dataclass(frozen=True)
class CliResult:
    """What one in-process `openfpa` invocation produced."""

    returncode: int
    stdout: str
    stderr: str


@pytest.fixture
def run_cli(capsys):
    """Call `pyfpa.cli.main(argv)` in this process and capture its JSON.

    Shelling out to a fresh interpreter hid the CLI from coverage. The console
    script contract is what a subprocess establishes, so tests/test_cli.py keeps
    2 subprocess tests for that and nothing else.
    """

    def _run(*args: str) -> CliResult:
        capsys.readouterr()
        try:
            returncode = main([*args])
        except SystemExit as exc:
            # JsonArgumentParser.error writes JSON to stderr and exits.
            returncode = 0 if exc.code is None else int(exc.code)
        captured = capsys.readouterr()
        return CliResult(returncode, captured.out, captured.err)

    return _run


@pytest.fixture
def sample_config() -> EntityConfig:
    return EntityConfig(
        name="Test Co",
        start_month="2026-01",
        horizon_months=12,
        tax_rate=0.0,
        channels=[
            Channel(name="D2C", annual_revenue=1200.0, growth_rate=0.0,
                    seasonality=[1.0] * 12, cogs_pct=0.5),
        ],
        opex=[OpexLine(name="Rent", kind="fixed", monthly_amount=100.0)],
        debt=[DebtInstrument(name="Term", kind="term_loan", opening_balance=1200.0,
                             annual_rate=0.12, monthly_principal=100.0)],
        working_capital=WorkingCapitalConfig(dso_days=30, dpo_days=30, dio_days=0),
        opening_balances=OpeningBalances(cash=500.0, ar=0.0, ap=0.0, inventory=0.0),
    )


@pytest.fixture
def directory_link():
    """Create a directory link, as a junction on Windows and a symlink elsewhere.

    Windows needs Developer Mode or elevation for a symlink, so a junction is the
    portable way to plant one in a test.
    """

    def _link(link: Path, target: Path) -> None:
        if os.name == "nt":
            completed = subprocess.run(
                ["cmd.exe", "/d", "/c", "mklink", "/J", str(link), str(target)],
                text=True,
                capture_output=True,
                check=False,
            )
            if completed.returncode != 0:
                pytest.fail(f"could not create test junction: {completed.stderr}")
            return
        link.symlink_to(target, target_is_directory=True)

    return _link


def output_json(result) -> dict:
    assert result.stdout, result.stderr
    return json.loads(result.stdout)


def failure(result, command: str) -> dict:
    assert result.returncode == 1, result.stdout
    payload = output_json(result)
    assert payload["command"] == command
    assert payload["ok"] is False
    return payload


def base_cfg(dio: float, inventory: float = 0.0) -> EntityConfig:
    return EntityConfig.model_validate({
        "name": "c", "start_month": "2026-01", "horizon_months": 12, "tax_rate": 0.0,
        "channels": [{"name": "C", "annual_revenue": 1_200_000.0, "growth_rate": 0.0,
                      "seasonality": [1.0] * 12, "cogs_pct": 0.5}],
        "opex": [], "debt": [],
        "working_capital": {"dso_days": 30.0, "dpo_days": 30.0, "dio_days": dio},
        "opening_balances": {"cash": 0.0, "inventory": inventory},
    })


def make_client(tmp_path: Path, name: str, dio: float, inventory: float = 0.0) -> ClientRef:
    root = tmp_path / name
    cfg = base_cfg(dio, inventory)
    snap = snapshot_forecast(cfg, cashflow_from_config(cfg), label="2026", created="2026-01-01")
    snap = snap.model_copy(update={"score": score_forecast(snap.predicted, snap.predicted)})
    (root / ".fpa" / "forecasts").mkdir(parents=True, exist_ok=True)
    save_snapshot(snap, root / ".fpa" / "forecasts" / "2026.snapshot.yaml")
    return ClientRef(path=str(root), type="d2c")


class Weekdays:
    def add_business_days(self, d: date, n: int) -> date:
        while n:
            d += timedelta(days=1)
            n -= d.weekday() < 5
        return d

    def check_horizon(self, d: date) -> None:
        return None


def seventh_of_next_month(day: date) -> date:
    following = pd.Period(day, freq="M") + 1
    return date(following.year, following.month, 7)


def ready_intake() -> Intake:
    intake = Intake(business_name="Acme")
    while questions := next_intake_questions(intake):
        for question in questions:
            intake = record_intake_fact(
                intake,
                key=question.key,
                answer=f"Known {question.key}",
                source_type="user",
                sources=["CFO interview"],
            )
    return intake


def call_mcp_tool(folder, name: str, arguments: dict) -> dict:
    reply = handle(Path(folder).resolve(), {
        "jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    assert reply is not None and "error" not in reply
    return reply["result"]


def connector_mappings(*, include_ignored: bool = False) -> MappingRegistry:
    rules = [
        MappingRule(source_id="gl-actuals", source_value="Product Revenue", target="revenue.product"),
        MappingRule(source_id="gl-actuals", source_value="Rent", target="opex.rent"),
    ]
    if include_ignored:
        rules.append(
            MappingRule(
                source_id="gl-actuals",
                source_value="Suspense",
                target="",
                status="ignored",
                rationale="Cleared before close",
            )
        )
    return MappingRegistry(mappings=rules)


def connector_fixture(path: Path, body: str = "Product Revenue,100\nRent,(20)\n") -> Path:
    path.write_text("Account,Amount\n" + body, encoding="utf-8")
    return path


def connector_manifest_values(**changes: Any) -> dict[str, Any]:
    values: dict[str, Any] = {
        "name": "quickbooks-pl",
        "source_id": "gl-actuals",
        "description": "Pull the monthly P&L.",
        "auth_method": "host_environment",
        "source_account_column": "Account",
        "source_amount_column": "Amount",
        "fixture_path": "fixtures/source.csv",
        "expected_totals": {"revenue.product": 100.0},
    }
    values.update(changes)
    return values


def scaffold_connector(company_root: Path, fixture: Path, **changes: Any):
    kwargs: dict[str, Any] = {
        "name": "quickbooks-pl",
        "source_id": "gl-actuals",
        "description": "Pull and normalize the monthly P&L.",
        "auth_method": "host_environment",
        "fixture": fixture,
        "account_column": "Account",
        "amount_column": "Amount",
        "mappings": connector_mappings(),
    }
    kwargs.update(changes)
    return scaffold_connector_bundle(company_root, **kwargs)


@pytest.fixture
def months():
    return fy_month_range(2027)  # 2026-07 .. 2027-06
