# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

from __future__ import annotations

import math
import sys
from decimal import Decimal
from pathlib import Path

import pandas as pd
import pytest

from pyfpa.analysis.inflation import (
    InflationPriceSplit,
    decompose_price_inflation,
    deflate_series,
    index_change,
    nominal_rate,
    real_rate,
    rebase_index,
)
from pyfpa.au import drivers
from pyfpa.au.drivers import fetch_abs_series
from pyfpa.au.payroll import Role, payroll_forecast
from pyfpa.config.schemas import Channel, EntityConfig, OpexLine, WorkingCapitalConfig
from pyfpa.models.opex import opex_from_config
from pyfpa.models.revenue import revenue_from_config

REPO = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO / "scripts"))
import au_drivers_snapshot as snapshot  # noqa: E402


def test_fisher_real_and_nominal_rates():
    assert math.isclose(real_rate(0.08, 0.03), 0.08 / 1.03 - 0.03 / 1.03, rel_tol=1e-12)
    assert math.isclose(real_rate(0.08, 0.03), (1.08 / 1.03) - 1.0, rel_tol=1e-12)
    assert math.isclose(nominal_rate(real_rate(0.08, 0.03), 0.03), 0.08, rel_tol=1e-12)
    with pytest.raises(ValueError, match="must be finite"):
        real_rate(float("nan"), 0.03)
    with pytest.raises(ValueError, match="must be finite"):
        real_rate(True, 0.03)
    with pytest.raises(ValueError, match="greater than -1"):
        real_rate(-1.0, 0.03)
    with pytest.raises(ValueError, match="greater than -1"):
        real_rate(0.05, -1.0)
    with pytest.raises(ValueError, match="greater than -1"):
        nominal_rate(-1.0, 0.03)
    with pytest.raises(ValueError, match="greater than -1"):
        nominal_rate(0.05, -1.0)
    with pytest.raises(ValueError, match="overflows finite"):
        real_rate(1e308, -0.9)
    with pytest.raises(ValueError, match="overflows finite"):
        nominal_rate(1e308, 1.0)


def test_rebase_index_and_index_change_and_deflate():
    # Rebase legacy 2011-12=100 quarterly CPI onto Sep 2025=100.0
    legacy = {"2024Q3": 139.1, "2025Q3": 143.6, "2026Q3": 149.2}
    rebased = rebase_index(legacy, "2025Q3", target_base=100.0)
    assert math.isclose(rebased["2025Q3"], 100.0, rel_tol=1e-12)
    assert math.isclose(rebased["2026Q3"], 149.2 / 143.6 * 100.0, rel_tol=1e-12)

    changes_1 = index_change(legacy, lag=1)
    assert list(changes_1) == ["2025Q3", "2026Q3"]
    assert math.isclose(changes_1["2025Q3"], 143.6 / 139.1 - 1.0, rel_tol=1e-12)
    assert index_change(legacy, lag=4) == {}

    nominal = {"2024Q3": 100_000.0, "2025Q3": 105_000.0, "2026Q3": 110_000.0}
    real = deflate_series(nominal, rebased, "2025Q3")
    assert math.isclose(real["2025Q3"], 105_000.0, rel_tol=1e-12)
    assert math.isclose(real["2026Q3"], 110_000.0 * rebased["2025Q3"] / rebased["2026Q3"], rel_tol=1e-12)

    with pytest.raises(ValueError, match="not in the index series"):
        rebase_index(legacy, "2023Q3")
    with pytest.raises(ValueError, match="greater than zero"):
        rebase_index(legacy, "2025Q3", target_base=0.0)
    with pytest.raises(ValueError, match="greater than zero"):
        rebase_index({"2025Q3": 100.0, "2026Q3": -1.0}, "2025Q3")
    with pytest.raises(ValueError, match="lag must be an integer"):
        index_change(legacy, lag=0)
    with pytest.raises(ValueError, match="lag must be an integer"):
        index_change(legacy, lag=False)
    with pytest.raises(ValueError, match="lag must be an integer"):
        index_change(legacy, lag=1.5)  # type: ignore[arg-type]
    with pytest.raises(ValueError, match="overflows finite"):
        rebase_index({"a": 1e307, "b": 1.0}, "b", target_base=100.0)
    with pytest.raises(ValueError, match="overflows finite"):
        index_change({"a": 0.5, "b": 1e308}, lag=1)
    # No premature overflow when amount * (base_index / period_index) stays finite
    assert math.isclose(
        deflate_series({"a": 1e307}, {"a": 100.0}, "a")["a"],
        1e307,
        rel_tol=1e-12,
    )
    with pytest.raises(ValueError, match="overflows finite"):
        deflate_series({"a": 1e308}, {"b": 200.0, "a": 100.0}, "b")
    with pytest.raises(ValueError, match="not in the index series"):
        deflate_series(nominal, rebased, "2020Q1")
    with pytest.raises(ValueError, match="missing index value"):
        deflate_series({"2027Q1": 100.0}, rebased, "2025Q3")


def test_decompose_price_inflation():
    split = decompose_price_inflation("100000.00", "5000.00", "0.032")
    assert split == InflationPriceSplit(
        total_price=Decimal("5000.00"),
        inflation=Decimal("3200.00"),
        real_price=Decimal("1800.00"),
    )
    assert split.inflation + split.real_price == split.total_price

    # Negative inflation / deflation rounds half away from zero
    neg = decompose_price_inflation(Decimal("100.00"), Decimal("-2.00"), Decimal("-0.01555"))
    assert neg.inflation == Decimal("-1.56")
    assert neg.real_price == Decimal("-0.44")
    assert neg.inflation + neg.real_price == neg.total_price

    with pytest.raises(ValueError, match="decimal string, integer or Decimal"):
        decompose_price_inflation(100.0, "5.00", "0.03")  # type: ignore[arg-type]
    with pytest.raises(ValueError, match="decimal string, integer or Decimal"):
        decompose_price_inflation(True, "5.00", "0.03")
    with pytest.raises(ValueError, match="plain decimal"):
        decompose_price_inflation("1e3", "5.00", "0.03")
    with pytest.raises(ValueError, match="must be finite"):
        decompose_price_inflation(Decimal("NaN"), "5.00", "0.03")
    with pytest.raises(ValueError, match="non-negative"):
        decompose_price_inflation("-1", "5.00", "0.03")
    with pytest.raises(ValueError, match="greater than -1"):
        decompose_price_inflation("100", "5.00", "-1")
    with pytest.raises(ValueError, match="whole cents"):
        decompose_price_inflation("100", "5.001", "0.03")


def test_abs_awote_ppi_and_base_period(monkeypatch, tmp_path):
    monkeypatch.setenv("ABS_API_KEY", "synthetic-unused")
    raw_awote = (
        b"TIME_PERIOD,REGION,OBS_VALUE,UNIT_MEASURE,REFERENCE BASE PERIOD\n"
        b"2025-S2,AUS,2010.0,AUD,Sep 2025 = 100.0\n"
        b"2026-S1,AUS,2050.5,AUD,Sep 2025 = 100.0\n"
        b"0000-S1,AUS,100.0,AUD,\n"
    )
    monkeypatch.setattr(drivers, "_fetch", lambda *args, **kwargs: raw_awote)
    series = fetch_abs_series("awote", dimensions={"REGION": "AUS"})
    assert series.frequency == "S"
    assert series.base_period == "Sep 2025 = 100.0"
    assert series.data == {"2025-S2": 2010.0, "2026-S1": 2050.5}
    assert [(s.period, s.reason) for s in series.skipped_observations] == [("0000-S1", "invalid period")]
    pd_series = series.to_series()
    assert list(pd_series.index) == ["2025-S2", "2026-S1"]

    raw_ambiguous_base = (
        b"TIME_PERIOD,REGION,OBS_VALUE,BASE_PERIOD\n"
        b"2025-Q3,AUS,143.6,2011-12 = 100\n"
        b"2025-Q4,AUS,100.32,Sep 2025 = 100.0\n"
    )
    monkeypatch.setattr(drivers, "_fetch", lambda *args, **kwargs: raw_ambiguous_base)
    with pytest.raises(ValueError, match="ambiguous ABS base period"):
        fetch_abs_series("cpi_quarterly")

    raw_ppi = b"TIME_PERIOD,REGION,OBS_VALUE\n2026-Q1,AUS,121.4\n2026-Q2,AUS,122.1\n"
    monkeypatch.setattr(drivers, "_fetch", lambda *args, **kwargs: raw_ppi)
    ppi = fetch_abs_series("ppi_final_demand")
    assert ppi.series_id == "PPI_FD_H"
    assert ppi.data == {"2026Q1": 121.4, "2026Q2": 122.1}

    # Test snapshot CLI --dimension parsing
    assert snapshot._parse_dimensions(["cpi_monthly:MEASURE=1", "cpi_monthly:REGION=50"]) == {
        "cpi_monthly": {"MEASURE": "1", "REGION": "50"}
    }
    with pytest.raises(ValueError, match="invalid --dimension"):
        snapshot._parse_dimensions(["badformat"])
    with pytest.raises(ValueError, match="invalid --dimension"):
        snapshot._parse_dimensions([":COL=VAL"])
    with pytest.raises(ValueError, match="invalid --dimension"):
        snapshot._parse_dimensions(["cpi_monthly:COL"])
    with pytest.raises(ValueError, match="invalid --dimension"):
        snapshot._parse_dimensions(["cpi_monthly:=VAL"])
    with pytest.raises(ValueError, match="unknown ABS series"):
        snapshot._parse_dimensions(["not_a_series:COL=VAL"])

    # Exercise snapshot.main() with --dimension
    monkeypatch.setattr(snapshot, "fetch_rba_series", lambda name: ppi)
    captured_dims: dict[str, dict[str, str] | None] = {}

    def _fake_abs(name: str, *, dimensions=None):
        captured_dims[name] = dimensions
        return ppi

    monkeypatch.setattr(snapshot, "fetch_abs_series", _fake_abs)
    monkeypatch.setattr(
        sys,
        "argv",
        ["au_drivers_snapshot.py", "--out", str(tmp_path), "--dimension", "cpi_monthly:REGION=50"],
    )
    assert snapshot.main() == 0
    assert captured_dims["cpi_monthly"] == {"REGION": "50"}


def test_opex_and_payroll_escalation():
    cfg = EntityConfig(
        name="EscCo",
        start_month="2026-07",
        horizon_months=24,
        tax_rate=0.25,
        channels=[
            Channel(
                name="Core",
                annual_revenue=120_000.0,
                growth_rate=0.0,
                seasonality=[1.0] * 12,
                cogs_pct=0.2,
            )
        ],
        opex=[
            OpexLine(name="Rent", kind="fixed", monthly_amount=1000.0, escalation_rate=0.04),
            OpexLine(name="Flat", kind="fixed", monthly_amount=500.0),
            OpexLine(name="Commission", kind="variable", pct_of_revenue=0.05),
        ],
        working_capital=WorkingCapitalConfig(dso_days=30, dpo_days=30, dio_days=0),
    )
    rev = revenue_from_config(cfg)
    opex = opex_from_config(cfg, rev)
    assert math.isclose(opex["Rent"].iloc[0], 1000.0)
    assert math.isclose(opex["Rent"].iloc[11], 1000.0)
    assert math.isclose(opex["Rent"].iloc[12], 1040.0)
    assert math.isclose(opex["Flat"].iloc[12], 500.0)

    with pytest.raises(ValueError, match="fixed opex lines"):
        OpexLine(name="Bad", kind="variable", pct_of_revenue=0.1, escalation_rate=0.03)
    with pytest.raises(ValueError, match="overflows finite"):
        bad_cfg = cfg.model_copy(
            update={
                "horizon_months": 36,
                "opex": [OpexLine(name="Huge", kind="fixed", monthly_amount=1.0, escalation_rate=1e200)],
            }
        )
        opex_from_config(bad_cfg, revenue_from_config(bad_cfg))
    with pytest.raises(ValueError, match="overflows finite"):
        huge_amt = cfg.model_copy(
            update={"opex": [OpexLine(name="Huge2", kind="fixed", monthly_amount=1e308, escalation_rate=10.0)]}
        )
        opex_from_config(huge_amt, rev)
    with pytest.raises(ValueError, match="must be finite"):
        Role(name="Inf", annual_salary=100_000.0, annual_escalation_rate=float("inf"))
    with pytest.raises(ValueError, match="overflows finite"):
        payroll_forecast(
            [Role(name="Big", annual_salary=1.0, annual_escalation_rate=1e200, escalation_month=7)],
            pd.period_range("2025-01", periods=19, freq="M"),
        )
    with pytest.raises(ValueError, match="overflows finite"):
        payroll_forecast(
            [Role(name="Big2", annual_salary=1e308, annual_escalation_rate=10.0, escalation_month=7)],
            pd.period_range("2025-06", periods=2, freq="M"),
        )
    empty = payroll_forecast([], pd.PeriodIndex([], freq="M"))
    assert len(empty) == 0

    months = pd.period_range("2025-01", periods=19, freq="M")
    roles = [
        Role(
            name="Accountant",
            annual_salary=120_000.0,
            annual_escalation_rate=0.04,
            escalation_month=7,
        ),
        Role(
            name="Starter",
            annual_salary=60_000.0,
            start_month="2025-07",
            annual_escalation_rate=0.05,
            escalation_month=7,
        ),
    ]
    payroll = payroll_forecast(roles, months)
    # 2025-01..2025-06: Accountant 10,000/mo; Starter not active
    assert math.isclose(payroll.loc[pd.Period("2025-01", freq="M"), "gross_wages"], 10_000.0)
    assert math.isclose(payroll.loc[pd.Period("2025-06", freq="M"), "gross_wages"], 10_000.0)
    # 2025-07: Accountant steps +4% -> 10,400; Starter begins at base 5,000 (anchor == period -> 0 steps)
    assert math.isclose(payroll.loc[pd.Period("2025-07", freq="M"), "gross_wages"], 15_400.0)
    # 2026-07: Accountant steps again (+4%^2 = 10,816); Starter steps once (+5% = 5,250)
    assert math.isclose(
        payroll.loc[pd.Period("2026-07", freq="M"), "gross_wages"],
        10_000.0 * (1.04**2) + 5_000.0 * 1.05,
        rel_tol=1e-12,
    )
