# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

import json
from itertools import permutations

import pytest

from pyfpa.memory.connectors import scaffold_connector_bundle
from pyfpa.memory.lineage import (
    MappingRegistry,
    MappingRule,
    SourceRecord,
    SourceRegistry,
    reconcile_account_table,
    save_mapping_registry,
    save_source_registry,
)


def reconcile(tmp_path, amounts, targets, expected=None, **options):
    path = tmp_path / "fabricated-aud.csv"
    path.write_text(
        "Account,Amount\n" + "".join(f"{i:03},{amount}\n" for i, amount in enumerate(amounts)),
        encoding="utf-8",
    )
    mappings = MappingRegistry(mappings=[
        MappingRule(
            source_id="fabricated-aud", source_value=f"{i:03}", target=target or "",
            status="mapped" if target else "ignored",
            rationale="Fabricated account deliberately outside the model" if target is None else "",
        )
        for i, target in enumerate(targets)
    ])
    original = path.read_bytes()
    try:
        return reconcile_account_table(
            path, source_id="fabricated-aud", mappings=mappings,
            account_column="Account", amount_column="Amount", expected=expected, **options,
        )
    finally:
        assert path.read_bytes() == original


@pytest.mark.parametrize("bad", ['"12', '"12"3'])
def test_controls_refuse_broken_quotes_after_valid_rows(tmp_path, bad):
    with pytest.raises(ValueError, match="malformed CSV"):
        reconcile(tmp_path, ["10", bad], ["a", "a"])


@pytest.mark.parametrize("amounts,expected,gap,passed", [
    (["1000000000000000.2"], 1000000000000000.25, 0, True),
    (["1000000000000000.3"], 1000000000000000.25, 0.1, False),
    (["0.005", "1e-1024"], 0, 0.005, False),
    (["0.005", "-1e-1024"], 0, 0.005, True),
    (["10000000.005"], 10000000, 0.005, True),
    (['"($10,000,000.05)"', "(٥e-3)"], -10000000.05, -0.005, True),
    (["20000000.10", "-10000000.045"], 10000000.05, 0.005, True),
    (["10000000.00500000001"], 10000000, 0.00500000001, False),
    (["140737488355328.01"], 2**47, 0.01, False),
    (["0.1", "0.2", "-0.3"], 0, 0, True),
])
def test_controls_compare_original_postings(tmp_path, amounts, expected, gap, passed):
    result = reconcile(tmp_path, amounts, ["a"] * len(amounts), {"a": expected})
    assert result["passed"] is passed
    assert result["variances"]["a"]["variance"] == gap


def test_control_tolerances_include_only_the_exact_boundary(tmp_path):
    def passed(amount, **options):
        return reconcile(tmp_path, [amount], ["a"], {"a": -10}, abs_tolerance=0, **options)["passed"]

    assert passed("-10.00000000001") is False
    assert passed("-10.1", tolerance=0.01) is True
    assert passed("-10.100000000000000000001", tolerance=0.01) is False
    small = reconcile(tmp_path, ["0.0000001"], ["a"], {"a": 0})
    assert small["mapped_totals"]["a"] != 0 and small["passed"] is True
    with pytest.raises(ValueError, match="out of range"):
        passed("1e-1000000000")
    assert reconcile(tmp_path, ["1e-324"], ["a"], {"a": 0})["passed"] is True
    assert reconcile(tmp_path, ["1e-324"], ["a"], {"a": 0}, abs_tolerance=0)["passed"] is False
    result = reconcile(tmp_path, ["1e-324", "-1e-324"], ["a", "a"], {"a": 0}, abs_tolerance=0)
    assert result["passed"] is True


def test_total_rounds_after_cancellation_across_targets(tmp_path):
    amounts = ["140737488355328.01", "-140737488355328"]
    split = reconcile(tmp_path, amounts, ["a", "b"])
    assert split["source_total"] == split["mapped_total"] == 0.01
    same = reconcile(tmp_path, amounts, ["a", "a"], {"a": 0.01}, abs_tolerance=0)
    assert same["mapped_totals"]["a"] == 0.01
    assert same["passed"] is True


def test_relative_control_uses_unrounded_gap_and_accepts_zero_at_any_scale(tmp_path):
    result = reconcile(
        tmp_path, ["7e-324", "0e-999999999999999999999"], ["a", "a"],
        {"a": 5e-324}, abs_tolerance=0, tolerance=0.39,
    )
    assert result["passed"] is False
    assert result["variances"]["a"]["variance_pct"] == 0.4


@pytest.mark.parametrize("amounts", list(permutations([2**47, 0.01, -(2**47)])))
def test_control_keeps_a_cent_between_opposing_postings(tmp_path, amounts):
    targets = ["revenue"] * 3
    for expected in (0, 0.01):
        result = reconcile(tmp_path, amounts, targets, {"revenue": expected})
        assert result["source_total"] == result["mapped_total"] == 0.01
        assert result["mapped_totals"] == {"revenue": 0.01}
        assert result["passed"] is (expected == 0.01)


@pytest.mark.parametrize("amounts,targets,expected", [
    ([1e308, 1e308], ["a", "b"], {"a": 1e308, "b": 1e308}),
    ([1e308, 1e308], ["a", "a"], {"a": 1e308}),
    ([1e308, 1e308], ["a", None], {"a": 1e308}),
    ([1e308, 1e308, -1e308], ["a", "b", None], {"a": 1e308, "b": 1e308}),
    ([1e308, 1e308, -1e308], ["a", "a", "a"], {"a": 1e308}),
    ([1e308, -1e308, 1e308], ["a", None, "b"], {"a": 1e308, "b": 1e308}),
    ([1e308, -1e308, 1e308], ["a", None, "a"], {"a": 1e308}),
    ([1e308, -1e308, 1e308, -1e308], ["a", "b", "a", "a"], {"a": 1e308, "b": -1e308}),
    ([1e308], ["a"], {"a": -1e308}),
    ([1.0], ["a"], {"a": 5e-324}),
])
def test_reconciliation_refuses_nonfinite_derived_values(tmp_path, amounts, targets, expected):
    with pytest.raises(ValueError, match="finite"):
        reconcile(tmp_path, amounts, targets, expected)


@pytest.mark.parametrize("value", [float("nan"), float("inf"), -float("inf")])
@pytest.mark.parametrize("target", ["a", "missing"])
def test_api_refuses_nonfinite_expected_controls(tmp_path, value, target):
    with pytest.raises(ValueError, match="finite"):
        reconcile(tmp_path, [100], ["a"], {target: value})


@pytest.mark.parametrize("value", [float("nan"), float("inf"), -float("inf"), -0.01])
@pytest.mark.parametrize("option", ["tolerance", "abs_tolerance"])
def test_api_refuses_invalid_tolerances(tmp_path, value, option):
    with pytest.raises(ValueError, match="finite|non-negative"):
        reconcile(tmp_path, [100], ["a"], {"a": 99}, **{option: value})


@pytest.mark.parametrize("amounts,expected,passed", [
    ([100, -40], {"a": 60}, True),
    ([100, -40], {"a": 59.99}, False),
    ([1e308, -1e308], {"a": 0}, True),
    ([1e308], {"a": 1e308}, True),
])
def test_finite_reconciliation_retains_controls(tmp_path, amounts, expected, passed):
    result = reconcile(tmp_path, amounts, ["a"] * len(amounts), expected)
    assert result["passed"] is passed
    json.dumps(result, allow_nan=False)


@pytest.fixture
def cli_workspace(tmp_path, run_cli):
    assert run_cli("init", str(tmp_path)).returncode == 0
    path = tmp_path / "fabricated-aud.csv"
    path.write_text("Account,Amount\n001,100\n002,-40\n", encoding="utf-8")
    save_source_registry(SourceRegistry(sources=[SourceRecord(
        source_id="fabricated-aud", kind="local_file", location=path.name,
        entity="Fabricated AU", currency="AUD", extraction_method="Synthetic fixture",
    )]), tmp_path / ".fpa/sources/registry.yaml")
    mappings = MappingRegistry(mappings=[
        MappingRule(source_id="fabricated-aud", source_value=code, target=target)
        for code, target in [("001", "a"), ("002", "b")]
    ])
    save_mapping_registry(mappings, tmp_path / ".fpa/mappings/registry.yaml")
    return path, mappings


@pytest.mark.parametrize("option", ["--tolerance", "--abs-tolerance"])
@pytest.mark.parametrize("value", ["nan", "inf", "-inf"])
def test_cli_refuses_nonfinite_tolerances(tmp_path, run_cli, cli_workspace, option, value):
    result = run_cli(
        "reconcile-source", str(tmp_path), "--source-id", "fabricated-aud",
        "--expected-json", '{"a": 99, "b": -40}', f"{option}={value}",
    )
    # Negative values already use the CLI's usage-error path, before reconciliation.
    assert result.returncode == (2 if value == "-inf" else 1), result.stdout
    payload = json.loads(result.stderr if value == "-inf" else result.stdout)
    assert payload["ok"] is False
    assert ("non-negative" if value == "-inf" else "finite") in payload["error"]["message"]
    json.dumps(payload, allow_nan=False)


@pytest.mark.parametrize("extra", [[], ["--allow-unmapped"]])
def test_cli_refuses_overflow_without_emitting_nonfinite_json(
    tmp_path, run_cli, cli_workspace, extra,
):
    path, _ = cli_workspace
    path.write_text("Account,Amount\n001,1e308\n002,1e308\n", encoding="utf-8")
    result = run_cli(
        "reconcile-source", str(tmp_path), "--source-id", "fabricated-aud",
        "--expected-json", '{"a": 1e308, "b": 1e308}', *extra,
    )
    assert result.returncode == 1, result.stdout
    payload = json.loads(result.stdout)
    assert payload["ok"] is False
    assert payload["error"]["type"] == "reconciliation_failed"
    assert "finite" in payload["error"]["message"]
    json.dumps(payload, allow_nan=False)


def test_connector_scaffold_refuses_overflow_before_creating_a_bundle(
    tmp_path, cli_workspace,
):
    path, mappings = cli_workspace
    path.write_text("Account,Amount\n001,1e308\n002,1e308\n", encoding="utf-8")
    bundle = tmp_path / "connectors/generated/fabricated-aud"
    with pytest.raises(ValueError, match="finite"):
        scaffold_connector_bundle(
            tmp_path, name="fabricated-aud", source_id="fabricated-aud",
            description="Fabricated AUD fixture", auth_method="host_environment", fixture=path,
            account_column="Account", amount_column="Amount", mappings=mappings,
        )
    assert not bundle.exists()


def test_scaffold_checks_saved_controls_before_install_or_overwrite(tmp_path, cli_workspace):
    path, mappings = cli_workspace
    bundle = tmp_path / "connectors/generated/fabricated-aud"

    def scaffold(overwrite=False):
        return scaffold_connector_bundle(
            tmp_path, name="fabricated-aud", source_id="fabricated-aud",
            description="Synthetic fixture", auth_method="host_environment", fixture=path,
            account_column="Account", amount_column="Amount", mappings=mappings, overwrite=overwrite,
        )

    wide = "Account,Amount\n001,140737488355328.01\n"
    path.write_text(wide, encoding="utf-8")
    with pytest.raises(ValueError, match="saved control totals"):
        scaffold()
    assert not bundle.exists()
    path.write_text("Account,Amount\n001,10000000.005\n", encoding="utf-8")
    scaffold()
    saved = {f: f.read_bytes() for f in bundle.rglob("*") if f.is_file()}
    assert saved
    path.write_text(wide, encoding="utf-8")
    with pytest.raises(ValueError, match="saved control totals"):
        scaffold(overwrite=True)
    assert saved == {f: f.read_bytes() for f in bundle.rglob("*") if f.is_file()}
