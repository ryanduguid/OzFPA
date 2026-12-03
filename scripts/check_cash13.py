"""Evaluate the Rust integration test's fabricated cases with the Python models."""

from __future__ import annotations

import json
import sys
from datetime import date

import pandas as pd
import yaml

from pyfpa.cash13.forecast import cash13_forecast
from pyfpa.cash13.scenarios import Scenario, compare_scenarios
from pyfpa.cash13.schemas import Cash13Config


def reference(source, alternatives):
    config = Cash13Config.model_validate(yaml.safe_load(source))
    changes = yaml.safe_load(alternatives)["scenarios"] if alternatives else []
    scenarios = [Scenario.model_validate(change) for change in changes]
    weekly = cash13_forecast(config).reset_index()
    table = compare_scenarios(config, scenarios).reset_index()
    return {
        "weekly": weekly.to_dict("records"),
        "scenarios": table.replace({pd.NA: None}).to_dict("records"),
    }


def band_reference(case):
    from pyfpa.cash13.bands import DelayRange, cash_floor_bands

    events = pd.DataFrame(case["events"], columns=["id", "date", "receipts", "payments"])
    rules = [DelayRange.model_validate(rule) for rule in case["delays"]]
    result = cash_floor_bands(**{**case, "events": events, "delays": rules})
    return {"summary": result.summary, "paths": result.paths.reset_index().to_dict("records")}


def collection_reference(case):
    from pyfpa.cash13.levers import debtor_lateness, pull_forward_levers

    events = pd.DataFrame(case["events"])
    events["date"] = pd.to_datetime(events["date"])
    invoices = pd.DataFrame(case["receivables"], columns=["id", "debtor", "due_date"])
    debtors = debtor_lateness(events, invoices)
    levers = pull_forward_levers(**{**case, "events": events, "receivables": invoices})
    return {"debtors": debtors.to_dict("records"), "levers": levers.to_dict("records")}


def action_reference(case):
    from pyfpa.cash13.actions import risk_week_actions

    config = Cash13Config.model_validate(case["forecast"])
    fields = ["amount", "due_on", "week"]
    invoices = pd.DataFrame(case["receivables"], columns=["invoice", "customer", *fields])
    bills = pd.DataFrame(case["payables"], columns=["bill", "payee", *fields])
    return risk_week_actions(config, invoices, bills).to_dict("records")


def records(frame):
    rows = frame.astype(object).where(frame.notna(), None).to_dict("records")
    return [{key: value.isoformat() if isinstance(value, date) else value for key, value in row.items()} for row in rows]


def ledger(case):
    return tuple(pd.DataFrame(case[key]) for key in ("invoices", "receipts", "open_invoices"))


def receipt_reference(case, closed):
    from pyfpa.cash13.receivables import predicted_receipt_flows, predicted_receipts
    from pyfpa.cash13.reforecast import reforecast_from_actuals

    start = date.fromisoformat(case["window_start"])
    prior = predicted_receipts(*ledger(case), start, case["weeks"])
    flows = [flow.model_dump(mode="json") for flow in predicted_receipt_flows(prior)]
    if closed is None:
        return case, {"receivables": records(prior), "receipts": flows}

    # Use the Python placements as the starting forecast for both engines.
    config = closed["forecast"]
    config["receipts"].extend(flows)
    result = reforecast_from_actuals(
        Cash13Config.model_validate(config), closed["actuals_by_week"], prior, *ledger(closed)
    )
    closed["predicted"] = records(prior)
    return closed, {
        "config": result.config.model_dump(mode="json"),
        "receivables": records(result.receivables),
        "changes": records(result.changes),
    }


def as_yaml(value):
    if value is None or isinstance(value, str):
        return value
    return yaml.safe_dump(value)


def month_reference(config):
    from pyfpa.backtest.holdout import scored_lines
    from pyfpa.backtest.score import (
        DEFAULT_SCORE_LINES,
        aggregate_periods,
        extract_lines,
        score_forecast,
    )

    weights, lines = scored_lines(config.get("score_lines", DEFAULT_SCORE_LINES), config.get("weights"))
    months = sorted(config["actuals_by_month"])
    forecast = pd.DataFrame([config["forecast_by_month"][month] for month in months])
    actual = [config["actuals_by_month"][month] for month in months]
    result = score_forecast(extract_lines(forecast, lines), aggregate_periods(actual, lines), weights=weights)
    return result.model_dump(mode="json")


def compare(command, config, changes):
    if command == "cashflow":
        from pyfpa.config.schemas import EntityConfig
        from pyfpa.models.cashflow import apply_receipt_delay, cashflow_from_config

        source = as_yaml(config)
        table = cashflow_from_config(EntityConfig.model_validate(yaml.safe_load(source)))
        if changes is not None:
            table = apply_receipt_delay(table, *changes)
        expected = {str(month): row for month, row in table.to_dict("index").items()}
        delay = [str(value) for value in changes] if changes is not None else None
        return {"command": command, "config": source, "expected": expected, "delay": delay}
    if command == "monthly-actuals-score":
        source = as_yaml(config)
        return {"command": command, "config": source, "expected": month_reference(yaml.safe_load(source))}
    if command == "weekly-actuals-score":
        from pyfpa.backtest.weekly import weekly_actuals_score

        forecast = Cash13Config.model_validate(config["forecast"])
        args = {k: v for k, v in config.items() if k != "forecast"}
        expected = weekly_actuals_score(forecast, **args).model_dump(mode="json")
        return {"command": command, "config": as_yaml(config), "expected": expected}
    if command in {"predicted-receipts", "reforecast"}:
        source, expected = receipt_reference(config, changes)
        return {"command": command, "config": as_yaml(source), "expected": expected}
    if command == "risk-week-actions":
        return {"command": command, "config": as_yaml(config), "expected": action_reference(config)}
    if command == "cash13":
        # JSON object keys are strings. Weekly overrides use integer keys in YAML.
        if isinstance(changes, dict):
            for scenario in changes["scenarios"]:
                for key in ("extra_receipts", "extra_payments"):
                    if key in scenario:
                        scenario[key] = {int(k): v for k, v in scenario[key].items()}
        config, changes = as_yaml(config), as_yaml(changes)
        expected = reference(config, changes)
        return {"command": command, "config": config, "scenarios": changes, "expected": expected}

    # Omitted fixture dates refer to the same first day. Reuse the object
    # so the YAML writer retains the original aliases.
    start = config["window_start"] = date.fromisoformat(config["window_start"])
    config["window_end"] = date.fromisoformat(config["window_end"]) if "window_end" in config else start
    for event in config["events"]:
        event["date"] = date.fromisoformat(event["date"]) if "date" in event else start
    for invoice in config.get("receivables", []):
        invoice["due_date"] = date.fromisoformat(invoice["due_date"])
    expected = {"cash-floor-bands": band_reference, "collections": collection_reference}[command](config)
    config = as_yaml(config)
    return {"command": command, "config": config, "expected": expected}


if __name__ == "__main__":
    print(json.dumps([compare(*case) for case in json.load(sys.stdin.buffer)], allow_nan=False))
