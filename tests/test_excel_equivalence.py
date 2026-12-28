from pathlib import Path

import pytest

pytest.importorskip("formulas")

from pyfpa.config.loader import load_config
from pyfpa.config.schemas import EntityConfig
from pyfpa.excel.model_workbook import model_to_excel
from pyfpa.excel.structure import verify_structure
from pyfpa.excel.verify import hardcode_report, verify_workbook
from pyfpa.models.cashflow import cashflow_from_config

REPO = Path(__file__).resolve().parents[1]


def test_ridgeline_workbook_reproduces_engine(tmp_path):
    cfg = load_config(REPO / "examples" / "ridgeline" / "config.yaml")
    path = tmp_path / "ridgeline.xlsx"
    model_to_excel(cfg, path)
    report = verify_workbook(path, cashflow_from_config(cfg))
    assert report.passed, report.failures[:10]
    assert report.lines_checked >= 10


def test_edge_config_nol_debt_seasonality_reproduces_engine(tmp_path):
    cfg = EntityConfig.model_validate({
        "name": "Edge", "start_month": "2026-04", "horizon_months": 24, "tax_rate": 0.25,
        "channels": [
            {"name": "A", "annual_revenue": 2_400_000.0, "growth_rate": 0.12,
             "seasonality": [1, 1, 2, 3, 2, 1, 1, 1, 2, 3, 4, 3], "cogs_pct": 0.55},
            {"name": "B", "annual_revenue": 900_000.0, "growth_rate": -0.05,
             "seasonality": [2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2], "cogs_pct": 0.35},
        ],
        "opex": [
            {"name": "fixed_g_a", "kind": "fixed", "monthly_amount": 80_000.0},
            {"name": "var_mktg", "kind": "variable", "pct_of_revenue": 0.07},
        ],
        "debt": [
            {"name": "term", "kind": "term_loan", "opening_balance": 240_000.0,
             "annual_rate": 0.09, "monthly_principal": 25_000.0},
            {"name": "loc", "kind": "loc", "opening_balance": 150_000.0, "annual_rate": 0.11},
        ],
        # Inventory days and the opening inventory keep every implied receipt, purchase
        # and supplier payment non-negative. At the earlier 75 days the seasonal falls
        # in cost of sales implied purchases as low as -203,650, which the working
        # capital model now refuses.
        "working_capital": {"dso_days": 38.0, "dpo_days": 42.0, "dio_days": 20.0},
        "opening_balances": {"cash": 25_000.0, "ar": 180_000.0, "ap": 110_000.0,
                              "inventory": 125_000.0, "nol": 500_000.0},
        "da_monthly": 6_000.0, "capex_monthly": 9_000.0,
    })
    path = tmp_path / "edge.xlsx"
    model_to_excel(cfg, path)
    report = verify_workbook(path, cashflow_from_config(cfg))
    assert report.passed, report.failures[:10]


def test_fixed_opex_escalation_reproduces_engine_in_every_year(tmp_path):
    cfg = EntityConfig.model_validate({
        "name": "Escalating", "start_month": "2026-07", "horizon_months": 26, "tax_rate": 0.25,
        "channels": [{"name": "A", "annual_revenue": 1_200_000.0, "seasonality": [1] * 12, "cogs_pct": 0.4}],
        "opex": [
            {"name": "rent", "kind": "fixed", "monthly_amount": 10_000.0, "escalation_rate": 0.04},
            {"name": "licence", "kind": "fixed", "monthly_amount": 2_000.0, "escalation_rate": -0.1},
            {"name": "insurance", "kind": "fixed", "monthly_amount": 500.0},
            {"name": "fees", "kind": "variable", "pct_of_revenue": 0.02},
        ],
        "working_capital": {"dso_days": 0, "dpo_days": 0, "dio_days": 0},
    })
    path = tmp_path / "escalating.xlsx"
    model_to_excel(cfg, path)
    engine = cashflow_from_config(cfg)
    # Year 3: 10,000 x 1.04^2 + 2,000 x 0.9^2 + 500 + 2% of 100,000.
    assert engine["opex"].iloc[24] == pytest.approx(10_816 + 1_620 + 500 + 2_000)
    report = verify_workbook(path, engine)
    assert report.passed, report.failures[:10]
    assert verify_structure(path).passed
    assert hardcode_report(path).passed
