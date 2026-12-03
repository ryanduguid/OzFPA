"""Compare the Rust command with the Python cash tables on fabricated inputs."""

from __future__ import annotations

import argparse
import json
import random
import subprocess
import tempfile
from itertools import chain
from pathlib import Path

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


def cases():
    example = Path(__file__).resolve().parents[1] / "examples" / "ridgeline"
    yield (example / "cash13.yaml").read_text(encoding="utf-8"), (
        example / "scenarios.yaml"
    ).read_text(encoding="utf-8")
    yield "opening_cash: 0", None
    rng = random.Random(731)
    for weeks in range(1, 53):
        config = {
            "opening_cash": rng.choice([-90.1, 0, 1.0e15, 0.3]),
            "weeks": weeks,
            "window_start": "2024-02-27",
        }
        if weeks % 2:
            config.update(facility_limit=100.0, headroom_buffer=0.1)
        changes = {"name": "Later"}
        for side in ("receipts", "disbursements"):
            flows = []
            for i, rule in enumerate(("once", "weekly", "biweekly", "monthly", "quarterly")):
                flow = {
                    "name": f"flow {i % 3}",
                    "amount": rng.choice([0, 0.1, 0.2, 0.3, rng.random() * 500]),
                    "start_week": rng.randint(1, 3),
                    "recurrence": rule,
                }
                if i % 2:
                    flow["end_week"] = max(3, weeks - 1)
                if rule in ("monthly", "quarterly"):
                    flow["anchor_date"] = rng.choice(["0001-01-31", "2024-02-29", "2025-05-10"])
                flows.append(flow)
            config[side] = flows
            changes[side] = [{"name": "flow 0", "amount_factor": 1.1, "delay_weeks": weeks % 5}]
        yield yaml.safe_dump(config), yaml.safe_dump({"scenarios": [changes]})


def current_cases():
    yield (
        'opening_cash: 0\nweeks: 1\nreceipts: [{name: "\\u001cA", start_week: 1, amount: 100}]\n'
        'disbursements: [{name: Rent, start_week: 1, amount: 100}]',
        'scenarios: [{name: Stress, receipts: [{name: A, amount_factor: 0}]}]',
    )
    # These overrides were added after the 0.9.0 Python release.
    # Adding the 2 units together before the scaled flow changes the result.
    sides = ("receipts", "disbursements")
    large = {"name": "Rent", "amount": 5.0e15, "start_week": 1}
    unit = {"name": "Rent", "amount": 1, "start_week": 1}
    source = {"opening_cash": 0, **{side: [large] for side in sides}}
    change = {
        "name": "Order",
        **{side: [{"name": "Rent", "amount_factor": 2}] for side in sides},
        **{f"add_{side}": [unit] for side in sides},
        "extra_receipts": {1: 1},
        "extra_payments": {1: 3},
    }
    # Keep a second case where dropping either addition changes the balance.
    visible = {
        "name": "Both sides",
        "add_receipts": [{**unit, "amount": 17}],
        "add_disbursements": [{**unit, "amount": 5}],
    }
    yield yaml.safe_dump(source), yaml.safe_dump({"scenarios": [change, visible]})
    for weeks in range(1, 53):
        config = {
            "opening_cash": 150,
            "weeks": weeks,
            "facility_limit": 200,
            "headroom_buffer": 50,
            "disbursements": [
                {"name": "Rent", "amount": 300, "start_week": 1, "recurrence": "weekly"},
            ],
        }
        scenarios = [
            {"name": "Equal buffer", "extra_receipts": {weeks: 300}},
            {"name": "Early payment", "opening_cash": 0, "extra_payments": {weeks: 30.1}},
            {"name": "No rent", "disbursements": [{"name": "Rent", "amount_factor": 0}]},
        ]
        yield yaml.safe_dump(config), yaml.safe_dump({"scenarios": scenarios})


def band_cases():
    from datetime import date, timedelta

    rng = random.Random(501)
    start = date(2026, 1, 29)
    amounts = [0.0, 0.001, 0.005, 1.005, 2.015, 12.375, 1000.0, 1e-9]
    for days in range(1, 43):
        events = [
            {
                "id": f"event-{i}",
                "date": start + timedelta(days=rng.randrange(days + 2)),
                "receipts": rng.choice(amounts),
                "payments": rng.choice(amounts),
            }
            for i in range(days % 15)
        ]
        # The draws follow event order, including fixed delays and out-of-window events.
        delays = []
        for i, high in enumerate([366, 0, 12]):
            ids = [event["id"] for event in events[i::4]][::-1]
            if ids:
                delays.append({"ids": ids, "low_days": high // 3, "high_days": high, "basis": "Example"})
        yield {
            "opening_cash": -rng.choice(amounts),
            "window_start": start,
            "window_end": start + timedelta(days=days - 1),
            "events": events,
            "delays": delays[::-1],
            "seed": [0, 7, 2**32, 2**63 - 1][days % 4],
            "runs": [1, 9, 20, 103][days % 4],
            "buffer": rng.choice(amounts),
        }


def band_reference(case):
    from pyfpa.cash13.bands import DelayRange, cash_floor_bands

    events = pd.DataFrame(case["events"], columns=["id", "date", "receipts", "payments"])
    rules = [DelayRange.model_validate(rule) for rule in case["delays"]]
    result = cash_floor_bands(**{**case, "events": events, "delays": rules})
    return {"summary": result.summary, "paths": result.paths.reset_index().to_dict("records")}


def canonical(value):
    return json.dumps(value, sort_keys=True, allow_nan=False).encode()


def check(binary, folder, source, alternatives):
    config = folder / "cash.yaml"
    config.write_text(source, encoding="utf-8")
    command = [binary, "cash13", config]
    if alternatives is not None:
        scenarios = folder / "scenarios.yaml"
        scenarios.write_text(alternatives, encoding="utf-8")
        command.extend(["--scenarios", scenarios])
    compare(command, folder, reference(source, alternatives))


def compare(command, folder, expected):
    before = {p.name: p.read_bytes() for p in folder.iterdir()}
    run = subprocess.run(command, cwd=folder, capture_output=True, timeout=30, check=False)
    if run.returncode or run.stderr:
        raise AssertionError((run.returncode, run.stderr, before))
    actual = canonical(json.loads(run.stdout))
    expected = canonical(expected)
    if actual != expected:
        raise AssertionError((before, actual, expected))
    if before != {p.name: p.read_bytes() for p in folder.iterdir()}:
        raise AssertionError("the command changed its working directory contents")


def check_rejections(binary, folder):
    config = folder / "cash.yaml"
    config.write_text("opening_cash: 100\nweeks: 1", encoding="utf-8")
    scenarios = folder / "scenarios.yaml"
    for invalid in [
        "scenarios: [{name: Stress, extra_payments: {1: 200, !x 1: 1}}]",
        "scenarios: [{name: First}, {name: Second, receipts: [{name: Missing}]}]",
    ]:
        scenarios.write_text(invalid, encoding="utf-8")
        run = subprocess.run(
            [binary, "cash13", config, "--scenarios", scenarios], cwd=folder,
            capture_output=True, timeout=30, check=False,
        )
        if run.returncode != 2 or run.stdout or not run.stderr:
            raise AssertionError((invalid, run))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--shared-only", action="store_true", help="use only cases supported by Python 0.9.0")
    args = parser.parse_args()
    binary = args.binary.resolve()
    inputs = cases() if args.shared_only else chain(cases(), current_cases())
    with tempfile.TemporaryDirectory() as tmp:
        for count, pair in enumerate(inputs, 1):
            check(binary, Path(tmp), *pair)
        check_rejections(binary, Path(tmp))
        config = Path(tmp) / "events.yaml"
        for simulations, case in enumerate(band_cases(), 1):
            config.write_text(yaml.safe_dump(case), encoding="utf-8")
            compare([binary, "cash-floor-bands", config], Path(tmp), band_reference(case))
    print(f"{count} forecasts and {simulations} delay simulations matched the Python tables")
