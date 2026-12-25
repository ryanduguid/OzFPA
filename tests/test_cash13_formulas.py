# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Regression tests for recalculating Excel formulas in 13-week cash workbooks."""

from __future__ import annotations

from pathlib import Path
from types import SimpleNamespace

import pytest
from openpyxl import load_workbook

from pyfpa.cash13.forecast import cash13_forecast
from pyfpa.cash13.schemas import Cash13Config
from pyfpa.io.reporting import forecast_to_excel


def test_cash13_plain_and_facility_workbooks_write_recalculating_formulas(tmp_path: Path) -> None:
    cfg = Cash13Config.model_validate({
        "opening_cash": 100_000,
        "weeks": 3,
        "facility_limit": 250_000,
        "min_liquidity": 300_000.005,
        "receipts": [{"name": "Sales", "amount": 50_000, "start_week": 1, "end_week": 3}],
        "disbursements": [{"name": "Rent", "amount": 70_000, "start_week": 2, "end_week": 2}],
    })
    weekly = cash13_forecast(cfg)
    out = tmp_path / "plain.xlsx"
    forecast_to_excel(weekly, out, cash13_config=cfg)

    ws = load_workbook(out)["Forecast"]
    assert ws.max_row == 4
    assert ws["D2"].value == "=B2-C2"
    assert ws["D3"].value == "=B3-C3"
    assert ws["E2"].value == "=100000+D2"
    assert ws["E3"].value == "=E2+D3"
    assert ws["E4"].value == "=E3+D4"
    assert ws["F2"].value == "=E2+250000"
    assert ws["F4"].value == "=E4+250000"
    assert ws["G2"].value == "=ROUND(F2,2)<ROUND(300000.005,2)"
    assert ws["G4"].value == "=ROUND(F4,2)<ROUND(300000.005,2)"

    no_limit = Cash13Config.model_validate({
        "opening_cash": -0.0,
        "weeks": 2,
        "min_liquidity": 50_000,
    })
    out_no_limit = tmp_path / "plain_no_limit.xlsx"
    forecast_to_excel(cash13_forecast(no_limit), out_no_limit, cash13_config=no_limit)
    ws_nl = load_workbook(out_no_limit)["Forecast"]
    assert ws_nl["E2"].value == "=0+D2"
    assert ws_nl["F2"].value == "=ROUND(E2,2)<ROUND(50000,2)"


def test_cash13_debt_interest_and_policy_workbooks_write_recalculating_formulas(
    tmp_path: Path,
) -> None:
    cfg = Cash13Config.model_validate({
        "opening_cash": 0,
        "weeks": 3,
        "facility_limit": 500_000,
        "opening_drawn": 150_000,
        "facility_rate": 0.052,
        "min_cash": 10_000,
        "auto_draw": True,
        "sweep_surplus": True,
        "facility_draws": [{"name": "Draw", "amount": 50_000, "start_week": 2}],
        "facility_repayments": [{"name": "Repay", "amount": 25_000, "start_week": 3}],
        "receipts": [{"name": "Sales", "amount": 20_000, "start_week": 1, "end_week": 3}],
        "disbursements": [{"name": "Costs", "amount": 10_000, "start_week": 1, "end_week": 3}],
    })
    weekly = cash13_forecast(cfg)
    out = tmp_path / "debt.xlsx"
    forecast_to_excel(weekly, out, cash13_config=cfg)

    # Columns: A=week, B=receipts, C=disbursements, D=facility_draws, E=facility_repayments,
    # F=facility_interest, G=auto_draws, H=auto_repayments, I=net_cash, J=ending_cash,
    # K=drawn_balance, L=available_facility, M=headroom.
    ws = load_workbook(out)["Forecast"]
    assert ws["F2"].value == "=150000*0.052/52"
    assert ws["F3"].value == "=K2*0.052/52"
    assert ws["I2"].value == "=(B2-C2-F2)+(D2-E2)"
    assert ws["J2"].value == "=0+I2"
    assert ws["J3"].value == "=J2+I3"
    assert ws["K2"].value == "=150000+D2-E2"
    assert ws["K3"].value == "=K2+D3-E3"
    assert ws["L2"].value == "=500000-K2"
    assert ws["M2"].value == "=J2+L2"

    no_rate = Cash13Config.model_validate({
        "opening_cash": -10_000,
        "weeks": 2,
        "facility_limit": 200_000,
        "opening_drawn": 50_000,
        "min_liquidity": 100_000,
    })
    out_no_rate = tmp_path / "debt_no_rate.xlsx"
    forecast_to_excel(cash13_forecast(no_rate), out_no_rate, cash13_config=no_rate)
    ws2 = load_workbook(out_no_rate)["Forecast"]
    assert ws2["F2"].value == "=(B2-C2)+(D2-E2)"
    assert ws2["G2"].value == "=-10000+F2"
    assert ws2["G3"].value == "=G2+F3"
    assert ws2["H2"].value == "=50000+D2-E2"
    assert ws2["H3"].value == "=H2+D3-E3"
    assert ws2["I2"].value == "=200000-H2"
    assert ws2["J2"].value == "=G2+I2"
    assert ws2["K2"].value == "=ROUND(J2,2)<ROUND(100000,2)"


def test_cash13_formulas_reject_missing_or_negative_config_fields(tmp_path: Path) -> None:
    cfg = Cash13Config.model_validate({
        "opening_cash": 10_000,
        "weeks": 2,
        "facility_limit": 50_000,
        "min_liquidity": 25_000,
    })
    weekly = cash13_forecast(cfg)
    missing_limit = SimpleNamespace(
        opening_cash=10_000,
        facility_limit=None,
        min_liquidity=25_000,
    )
    with pytest.raises(ValueError, match="cash13_config.facility_limit is required"):
        forecast_to_excel(weekly, tmp_path / "bad_none.xlsx", cash13_config=missing_limit)

    negative_limit = SimpleNamespace(
        opening_cash=10_000,
        facility_limit=-50_000,
        min_liquidity=25_000,
    )
    with pytest.raises(ValueError, match="cash13_config.facility_limit must be non-negative"):
        forecast_to_excel(weekly, tmp_path / "bad_neg.xlsx", cash13_config=negative_limit)
