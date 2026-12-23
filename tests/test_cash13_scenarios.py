# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

from __future__ import annotations

import json
from datetime import date
from pathlib import Path

import pandas as pd
import pytest
import yaml
from openpyxl import load_workbook
from pydantic import ValidationError

import pyfpa
from pyfpa import Cash13Config, FlowChange, Scenario, WeeklyFlow
from pyfpa.cash13.scenarios import MAX_SCENARIOS, comparison_records

RIDGELINE = Path(__file__).resolve().parents[1] / "examples" / "ridgeline"


def _base() -> Cash13Config:
    return Cash13Config(
        opening_cash=100.0,
        weeks=4,
        receipts=[
            WeeklyFlow(name="Sales", amount=50.0, start_week=1, recurrence="weekly"),
            WeeklyFlow(name="Debtor", amount=200.0, start_week=2),
            WeeklyFlow(name="Debtor", amount=100.0, start_week=4),
        ],
        disbursements=[WeeklyFlow(name="Rent", amount=120.0, start_week=1, recurrence="weekly")],
    )


def test_a_delay_moves_every_flow_of_that_name_and_can_leave_the_horizon() -> None:
    changed = pyfpa.apply_scenario(_base(), Scenario(
        name="late", receipts=[FlowChange(name="Debtor", delay_weeks=2)]))
    debtors = [flow for flow in changed.receipts if flow.name == "Debtor"]
    assert [flow.start_week for flow in debtors] == [4, 6]
    weekly = pyfpa.cash13_forecast(changed)
    # Week 6 is past the 4-week horizon, so only the first debtor arrives, in week 4.
    assert weekly["receipts"].tolist() == [50.0, 50.0, 50.0, 250.0]


def test_a_factor_scales_and_additions_append_without_touching_the_base() -> None:
    base = _base()
    changed = pyfpa.apply_scenario(base, Scenario(
        name="down",
        receipts=[FlowChange(name="Sales", amount_factor=0.5)],
        add_disbursements=[WeeklyFlow(name="Hire", amount=30.0, start_week=3, recurrence="weekly")],
    ))
    weekly = pyfpa.cash13_forecast(changed)
    assert weekly["receipts"].tolist() == [25.0, 225.0, 25.0, 125.0]
    assert weekly["disbursements"].tolist() == [120.0, 120.0, 150.0, 150.0]
    assert [flow.amount for flow in base.receipts] == [50.0, 200.0, 100.0]


def test_compare_lists_base_first_with_trough_and_closing_cash() -> None:
    table = pyfpa.compare_scenarios(_base(), [
        Scenario(name="late", receipts=[FlowChange(name="Debtor", delay_weeks=2)]),
    ])
    assert table.index.tolist() == ["base", "late"]
    # Base: 100 +50-120=30, +250-120=160, +50-120=90, +150-120=120.
    base = table.loc["base"]
    assert (base["min_cash"], base["min_week"], base["ending_cash"]) == (30.0, 1, 120.0)
    assert pd.isna(base["first_negative_week"])
    # Late: 30, -40, -110, +130 -> 20.
    late = table.loc["late"]
    assert (late["min_cash"], late["min_week"], late["first_negative_week"], late["ending_cash"]) == (
        -110.0, 3, 2, 20.0)


@pytest.mark.parametrize(
    "scenario",
    [
        Scenario(name="typo", receipts=[FlowChange(name="Debtors", delay_weeks=1)]),
        Scenario(name="wrong side", disbursements=[FlowChange(name="Sales", amount_factor=0)]),
        Scenario(name="twice", receipts=[FlowChange(name="Sales"), FlowChange(name="Sales")]),
    ],
)
def test_an_unmatched_or_repeated_change_is_refused(scenario: Scenario) -> None:
    with pytest.raises(ValueError):
        pyfpa.apply_scenario(_base(), scenario)


def test_scenario_names_must_be_unique_and_not_base() -> None:
    with pytest.raises(ValueError):
        pyfpa.compare_scenarios(_base(), [Scenario(name="base")])
    with pytest.raises(ValueError):
        pyfpa.compare_scenarios(_base(), [Scenario(name="a"), Scenario(name="a")])


def test_negative_changes_and_unknown_keys_fail_validation() -> None:
    with pytest.raises(ValidationError):
        FlowChange(name="Sales", amount_factor=-1)
    with pytest.raises(ValidationError):
        FlowChange(name="Sales", delay_weeks=-1)
    for factor in (float("inf"), float("nan")):
        with pytest.raises(ValidationError):
            FlowChange(name="Sales", amount_factor=factor)


def test_a_factor_that_overflows_the_amount_is_refused() -> None:
    base = Cash13Config(opening_cash=0.0, receipts=[WeeklyFlow(name="Big", amount=1e308, start_week=1)])
    with pytest.raises(ValueError, match="not a finite amount"):
        pyfpa.apply_scenario(base, Scenario(name="x", receipts=[FlowChange(name="Big", amount_factor=10)]))
    with pytest.raises(ValidationError):
        Scenario.model_validate({"name": "x", "recipts": []})


def test_the_ridgeline_example_scenarios_load_and_compare() -> None:
    config = pyfpa.load_cash13_config(RIDGELINE / "cash13.yaml")
    scenarios = pyfpa.load_cash13_scenarios(RIDGELINE / "scenarios.yaml")
    table = pyfpa.compare_scenarios(config, scenarios)
    assert table.index.tolist() == [
        "base", "Wholesale pays 5 weeks late", "D2C sales 20 per cent down", "Hire two staff from week 5"]
    for name in table.index[1:]:
        assert table.loc[name, "ending_cash"] < table.loc["base", "ending_cash"]


def test_a_delay_moves_the_end_week_with_the_start() -> None:
    base = Cash13Config(opening_cash=0.0, weeks=6, disbursements=[
        WeeklyFlow(name="Lease", amount=10.0, start_week=1, recurrence="weekly", end_week=3)])
    changed = pyfpa.apply_scenario(base, Scenario(
        name="later", disbursements=[FlowChange(name="Lease", delay_weeks=2)]))
    assert pyfpa.cash13_forecast(changed)["disbursements"].tolist() == [0.0, 0.0, 10.0, 10.0, 10.0, 0.0]


def test_a_delay_moves_a_monthly_flows_anchor_date() -> None:
    base = Cash13Config(opening_cash=0.0, window_start=date(2026, 11, 2), disbursements=[
        WeeklyFlow(name="Rent", amount=10.0, start_week=1, recurrence="monthly",
                   anchor_date=date(2026, 11, 3))])
    changed = pyfpa.apply_scenario(base, Scenario(
        name="later", disbursements=[FlowChange(name="Rent", delay_weeks=2)]))
    assert changed.disbursements[0].anchor_date == date(2026, 11, 17)

    def weeks_paid(config: Cash13Config) -> list[int]:
        paid = pyfpa.cash13_forecast(config)["disbursements"]
        return [int(week) for week, amount in paid.items() if amount]

    # The 3rd of each month is weeks 1, 5 and 9; the 17th is weeks 3, 7 and 11.
    assert weeks_paid(base) == [1, 5, 9]
    assert weeks_paid(changed) == [3, 7, 11]


def test_a_delay_across_a_month_end_keeps_the_later_day_of_month() -> None:
    base = Cash13Config(opening_cash=0.0, window_start=date(2027, 1, 25), disbursements=[
        WeeklyFlow(name="Loan", amount=10.0, start_week=1, end_week=10, recurrence="monthly",
                   anchor_date=date(2027, 1, 31))])
    changed = pyfpa.apply_scenario(base, Scenario(
        name="later", disbursements=[FlowChange(name="Loan", delay_weeks=1)]))
    late = changed.disbursements[0]
    assert (late.anchor_date, late.start_week, late.end_week) == (date(2027, 2, 7), 2, 11)

    def weeks_paid(config: Cash13Config) -> list[int]:
        paid = pyfpa.cash13_forecast(config)["disbursements"]
        return [int(week) for week, amount in paid.items() if amount]

    # Base: 31 January, 28 February and 31 March (weeks 1, 5 and 10); 30 April
    # is week 14. Delayed: 7 February, 7 March and 7 April (weeks 2, 6 and 11),
    # which the shifted end week 11 keeps.
    assert weeks_paid(base) == [1, 5, 10]
    assert weeks_paid(changed) == [2, 6, 11]


def test_opening_cash_and_extra_weekly_flows_override_base() -> None:
    base = _base()
    changed = pyfpa.apply_scenario(base, Scenario(
        name="cash buffer",
        opening_cash=0.0,
        extra_receipts={4: 250.0, 1: 40.0},
        extra_payments={2: 30.0},
    ))
    assert changed.opening_cash == 0.0
    weekly = pyfpa.cash13_forecast(changed)
    # Receipts: [50+40, 250, 50, 150+250]; disbursements: [120, 150, 120, 120].
    assert weekly["receipts"].tolist() == [90.0, 250.0, 50.0, 400.0]
    assert weekly["disbursements"].tolist() == [120.0, 150.0, 120.0, 120.0]
    assert weekly["ending_cash"].tolist() == [-30.0, 70.0, 0.0, 280.0]

    negative_open = pyfpa.apply_scenario(base, Scenario(name="overdrawn", opening_cash=-50.0))
    assert negative_open.opening_cash == -50.0
    assert pyfpa.cash13_forecast(negative_open)["ending_cash"].iloc[0] == -120.0


def test_extra_week_past_horizon_is_refused() -> None:
    with pytest.raises(ValueError, match="extra receipt week 5 must be at most 4"):
        pyfpa.apply_scenario(_base(), Scenario(name="too late", extra_receipts={5: 10.0}))
    with pytest.raises(ValueError, match="extra payment week 6 must be at most 4"):
        pyfpa.apply_scenario(_base(), Scenario(name="too late", extra_payments={6: 10.0}))


def test_more_than_max_scenarios_and_case_collisions_are_refused(tmp_path: Path) -> None:
    max_cases = [Scenario(name=f"s{i}") for i in range(MAX_SCENARIOS)]
    at_limit = pyfpa.compare_scenarios(_base(), max_cases)
    assert len(at_limit) == MAX_SCENARIOS + 1

    too_many = [Scenario(name=f"s{i}") for i in range(MAX_SCENARIOS + 1)]
    with pytest.raises(ValueError, match="at most 8 scenarios"):
        pyfpa.compare_scenarios(_base(), too_many)
    with pytest.raises(ValueError, match="must not be 'base'"):
        pyfpa.compare_scenarios(_base(), [Scenario(name=" Base ")])
    with pytest.raises(ValueError, match="must be unique"):
        pyfpa.compare_scenarios(_base(), [Scenario(name="Upside"), Scenario(name="upside")])

    file_at_limit = tmp_path / "eight.yaml"
    file_at_limit.write_text(
        "scenarios:\n" + "".join(f"  - name: s{i}\n" for i in range(MAX_SCENARIOS)),
        encoding="utf-8",
    )
    assert len(pyfpa.load_cash13_scenarios(file_at_limit)) == MAX_SCENARIOS

    file_too_many = tmp_path / "nine.yaml"
    file_too_many.write_text(
        "scenarios:\n" + "".join(f"  - name: s{i}\n" for i in range(MAX_SCENARIOS + 1)),
        encoding="utf-8",
    )
    with pytest.raises(ValueError, match="at most 8 scenarios"):
        pyfpa.load_cash13_scenarios(file_too_many)


@pytest.mark.parametrize(
    "payload",
    [
        {"name": ""},
        {"name": "   "},
        {"name": "x", "opening_cash": True},
        {"name": "x", "opening_cash": float("nan")},
        {"name": "x", "opening_cash": float("inf")},
        {"name": "x", "receipts": [{"name": "   "}]},
        {"name": "x", "receipts": [{"name": "Sales", "amount_factor": True}]},
        {"name": "x", "receipts": [{"name": "Sales", "delay_weeks": False}]},
        {"name": "x", "add_receipts": [{"name": "  ", "amount": 10, "start_week": 1}]},
        {"name": "x", "add_receipts": [{"name": "Grant", "amount": True, "start_week": 1}]},
        {"name": "x", "add_receipts": [{"name": "Grant", "amount": 10, "start_week": False}]},
        {"name": "x", "add_disbursements": [{"name": "", "amount": 10, "start_week": 1}]},
        {"name": "x", "add_disbursements": [{"name": "Hire", "amount": 10, "start_week": 1, "end_week": True}]},
        {"name": "x", "extra_receipts": [100]},
        {"name": "x", "extra_receipts": {0: 100}},
        {"name": "x", "extra_receipts": {"1": 100}},
        {"name": "x", "extra_receipts": {1: -10}},
        {"name": "x", "extra_receipts": {1: float("nan")}},
        {"name": "x", "extra_receipts": {True: 100}},
        {"name": "x", "extra_receipts": {1.0: 100}},
        {"name": "x", "extra_receipts": {1: False}},
        {"name": "x", "extra_payments": {1: "bad"}},
    ],
)
def test_scenario_validation_rejects_empty_names_booleans_and_bad_numbers(payload: dict[str, object]) -> None:
    with pytest.raises(ValidationError):
        Scenario.model_validate(payload)


def test_added_weekly_flow_name_is_trimmed() -> None:
    scenario = Scenario.model_validate({
        "name": "  Upside  ",
        "add_receipts": [{"name": "  Grant  ", "amount": 100, "start_week": 1}],
    })
    assert scenario.name == "Upside"
    assert scenario.add_receipts[0].name == "Grant"


@pytest.mark.parametrize(
    "text",
    [
        "",
        "- name: only list\n",
        "scenarios: not a list\n",
        "scenarios: []\nextra: 1\n",
        "scenarios:\n  - name: a\n    opening_cash: 1\n    opening_cash: 2\n",
        "scenarios:\n  - name: a\n    extra_receipts:\n      1: 10\n      1: 20\n",
        'scenarios:\n  - name: a\n    extra_receipts:\n      1: 50000\n      "1": 100\n',
        'scenarios:\n  - name: a\n    extra_payments:\n      "1": 50000\n      "01": 100\n',
    ],
)
def test_load_cash13_scenarios_rejects_malformed_and_duplicate_yaml(tmp_path: Path, text: str) -> None:
    path = tmp_path / "bad.yaml"
    path.write_text(text, encoding="utf-8")
    with pytest.raises((ValueError, yaml.YAMLError)):
        pyfpa.load_cash13_scenarios(path)


def test_comparison_records_handles_facility_and_plain_scalars() -> None:
    cfg = _base().model_copy(update={"facility_limit": 200.0, "headroom_buffer": 25.0})
    table = pyfpa.compare_scenarios(cfg, [
        Scenario(name="dip", extra_payments={2: 300.0}),
    ])
    records = pyfpa.comparison_records(table)
    assert records == comparison_records(table)
    assert [row["scenario"] for row in records] == ["base", "dip"]
    assert records[0]["first_negative_week"] is None
    assert records[0]["negative_weeks"] == []
    assert records[1]["first_negative_week"] == 2
    assert records[1]["first_headroom_breach_week"] == 3
    assert comparison_records(pd.DataFrame({"min_cash": [10.0]}, index=["base"])) == [
        {"scenario": "base", "min_cash": 10.0}
    ]


def test_cli_cash13_builds_workbook_and_side_by_side_scenarios(tmp_path: Path, run_cli) -> None:
    config_path = tmp_path / "cash13.yaml"
    config_path.write_text((RIDGELINE / "cash13.yaml").read_text(encoding="utf-8"), encoding="utf-8")
    scenarios_path = tmp_path / "scenarios.yaml"
    scenarios_path.write_text(
        "scenarios:\n"
        "  - name: Cash injection\n"
        "    opening_cash: 250000\n"
        "    extra_receipts:\n"
        "      3: 80000\n"
        "  - name: Extra supplier bill\n"
        "    extra_payments:\n"
        "      2: 50000\n"
        "  - name: Slower sales\n"
        "    receipts:\n"
        "      - name: D2C daily sales\n"
        "        amount_factor: 0.75\n",
        encoding="utf-8",
    )

    plain_out = tmp_path / "plain" / "cash13.xlsx"
    plain_result = run_cli("cash13", str(tmp_path), "--config", str(config_path), "--out", str(plain_out))
    assert plain_result.returncode == 0, plain_result.stderr
    plain_payload = json.loads(plain_result.stdout)
    assert plain_payload["command"] == "cash13"
    assert "scenarios" not in plain_payload["data"]
    assert plain_payload["data"]["closing_cash"] == 16000.0
    assert load_workbook(plain_out).sheetnames == ["Forecast"]

    out_path = tmp_path / "nested" / "compare.xlsx"
    result = run_cli(
        "cash13", str(tmp_path),
        "--config", str(config_path),
        "--scenarios", str(scenarios_path),
        "--out", str(out_path),
    )
    assert result.returncode == 0, result.stderr
    payload = json.loads(result.stdout)
    rows = payload["data"]["scenarios"]
    assert [row["scenario"] for row in rows] == [
        "base", "Cash injection", "Extra supplier bill", "Slower sales"
    ]
    assert rows[0]["ending_cash"] == 16000.0
    assert rows[0]["min_week"] == 7
    assert rows[1]["ending_cash"] == 196000.0
    assert rows[1]["first_negative_week"] is None
    assert rows[2]["ending_cash"] == -34000.0
    assert rows[3]["min_week"] == 7

    wb = load_workbook(out_path)
    assert wb.sheetnames == ["Forecast", "Scenarios"]
    ws = wb["Scenarios"]
    headers = [ws.cell(row=1, column=i).value for i in range(1, ws.max_column + 1)]
    assert headers == ["scenario", "min_cash", "min_week", "first_negative_week", "negative_weeks", "ending_cash"]
    assert [ws.cell(row=r, column=1).value for r in range(2, 6)] == [
        "base", "Cash injection", "Extra supplier bill", "Slower sales"
    ]
    assert ws.cell(row=2, column=6).value == 16000.0
    assert ws.cell(row=3, column=4).value is None
    assert ws.cell(row=2, column=5).value == "3, 6, 7, 8, 11"


def test_cli_cash13_refuses_bad_inputs_without_touching_existing_workbook(tmp_path: Path, run_cli) -> None:
    config_path = tmp_path / "cash13.yaml"
    config_path.write_text((RIDGELINE / "cash13.yaml").read_text(encoding="utf-8"), encoding="utf-8")
    scenarios_path = tmp_path / "scenarios.yaml"
    scenarios_path.write_text((RIDGELINE / "scenarios.yaml").read_text(encoding="utf-8"), encoding="utf-8")
    existing = tmp_path / "out.xlsx"
    existing.write_bytes(b"keep")

    bad_ext = run_cli("cash13", str(tmp_path), "--config", str(config_path), "--out", str(tmp_path / "out.csv"))
    assert bad_ext.returncode == 1
    assert json.loads(bad_ext.stdout)["error"]["type"] == "invalid_cash13"

    alias_cfg = tmp_path / "alias_cfg.xlsx"
    alias_scen = tmp_path / "alias_scen.xlsx"
    alias_cfg.write_bytes(config_path.read_bytes())
    alias_scen.write_bytes(scenarios_path.read_bytes())
    for args in (
        ["--config", str(alias_cfg), "--out", str(alias_cfg)],
        ["--config", str(config_path), "--scenarios", str(alias_scen), "--out", str(alias_scen)],
    ):
        res = run_cli("cash13", str(tmp_path), *args)
        assert res.returncode == 1
        assert json.loads(res.stdout)["error"]["type"] == "invalid_cash13"

    bad_scenarios = tmp_path / "bad_scenarios.yaml"
    for text in (
        "scenarios:\n  - name: ''\n",
        "scenarios:\n" + "".join(f"  - name: s{i}\n" for i in range(1, 10)),
        "scenarios:\n  - name: a\n    extra_receipts:\n      14: 100\n",
        "scenarios: [\n",
    ):
        bad_scenarios.write_text(text, encoding="utf-8")
        res = run_cli(
            "cash13", str(tmp_path),
            "--config", str(config_path), "--scenarios", str(bad_scenarios), "--out", str(existing), "--overwrite",
        )
        assert res.returncode == 1
        assert json.loads(res.stdout)["error"]["type"] == "invalid_cash13"
        assert existing.read_bytes() == b"keep"


def test_cli_cash13_includes_facility_headroom_columns_with_scenarios(tmp_path: Path, run_cli) -> None:
    config_path = tmp_path / "cash13_facility.yaml"
    config_path.write_text(
        (RIDGELINE / "cash13.yaml").read_text(encoding="utf-8")
        + "facility_limit: 250000\nheadroom_buffer: 30000\n",
        encoding="utf-8",
    )
    scenarios_path = tmp_path / "scenarios.yaml"
    scenarios_path.write_text(
        "scenarios:\n"
        "  - name: Shock\n"
        "    extra_payments:\n"
        "      7: 170000\n",
        encoding="utf-8",
    )
    out_path = tmp_path / "facility.xlsx"
    res = run_cli(
        "cash13", str(tmp_path),
        "--config", str(config_path), "--scenarios", str(scenarios_path), "--out", str(out_path),
    )
    assert res.returncode == 0, res.stderr
    rows = json.loads(res.stdout)["data"]["scenarios"]
    assert rows[0]["first_headroom_breach_week"] is None
    assert rows[0]["headroom_breach_weeks"] == []
    assert rows[1]["min_headroom"] == -66000.0
    assert rows[1]["first_headroom_breach_week"] == 7
    assert rows[1]["headroom_breach_weeks"] == [7, 8]
    ws = load_workbook(out_path)["Scenarios"]
    headers = [ws.cell(row=1, column=i).value for i in range(1, ws.max_column + 1)]
    assert headers == [
        "scenario", "min_cash", "min_week", "first_negative_week", "negative_weeks",
        "min_headroom", "first_headroom_breach_week", "headroom_breach_weeks", "ending_cash",
    ]
    assert ws.cell(row=2, column=7).value is None
    assert ws.cell(row=3, column=7).value == 7
    assert ws.cell(row=3, column=8).value == "7, 8"


def test_scenario_models_reject_string_numeric_coercion(tmp_path: Path) -> None:
    assert WeeklyFlow(name="Sales", amount=100, start_week=1, end_week=None).end_week is None
    assert Scenario(name="ExplicitNone", opening_cash=None).opening_cash is None
    with pytest.raises(ValidationError, match="amount must be a number"):
        WeeklyFlow(name="Sales", amount="100", start_week=1)  # type: ignore[arg-type]
    with pytest.raises(ValidationError, match="start_week must be a whole number"):
        WeeklyFlow(name="Sales", amount=100, start_week="1")  # type: ignore[arg-type]
    with pytest.raises(ValidationError, match="end_week must be a whole number"):
        WeeklyFlow(name="Sales", amount=100, start_week=1, end_week="4")  # type: ignore[arg-type]
    with pytest.raises(ValidationError, match="amount_factor must be a number"):
        FlowChange(name="Sales", amount_factor="0.9")  # type: ignore[arg-type]
    with pytest.raises(ValidationError, match="delay_weeks must be a whole number"):
        FlowChange(name="Sales", delay_weeks="2")  # type: ignore[arg-type]
    with pytest.raises(ValidationError, match="opening_cash must be a number"):
        Scenario(name="Tight", opening_cash="100")  # type: ignore[arg-type]
    with pytest.raises(ValidationError, match="extra_receipts amount must be a number"):
        Scenario(name="Tight", extra_receipts={1: "100"})  # type: ignore[dict-item]
    with pytest.raises(ValidationError, match="extra_payments amount must be a number"):
        Scenario(name="Tight", extra_payments={1: "50"})  # type: ignore[dict-item]

    mixed = tmp_path / "mixed.yaml"
    mixed.write_text("scenarios: []\n1: bad\nextra: 1\n", encoding="utf-8")
    with pytest.raises(ValueError, match="unexpected keys in scenarios file"):
        pyfpa.load_cash13_scenarios(mixed)
