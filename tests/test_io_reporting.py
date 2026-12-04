import pandas as pd
import pytest
from openpyxl import load_workbook

import pyfpa
from pyfpa.io.reporting import forecast_to_excel, to_briefing_md

REPO_ROOT = __import__("pathlib").Path(__file__).resolve().parents[1]


def _monthly():
    return pyfpa.cashflow_from_config(
        pyfpa.load_config(REPO_ROOT / "examples/ridgeline/config.yaml")
    )


def test_briefing_has_title_headline_and_table():
    md = to_briefing_md(_monthly(), title="Ridgeline Briefing")
    assert md.startswith("# Ridgeline Briefing")
    assert "## Headline" in md
    assert "**Revenue:**" in md
    assert "**Ending cash:**" in md
    assert "## Monthly" in md
    # 12 month rows in the table (one pipe-row per month)
    assert md.count("| 2026-") == 12


def test_briefing_includes_runway_when_provided():
    runway = {"min_cash": -85000.0, "min_week": 6, "first_negative_week": 3}
    md = to_briefing_md(_monthly(), runway=runway)
    assert "## 13-Week Cash Runway" in md
    assert "week 6" in md
    assert "week 3" in md
    # negative money renders as -$85,000, not $-85,000
    assert "-$85,000" in md
    assert "$-85,000" not in md


def test_briefing_names_the_weeks_below_zero():
    runway = {"min_cash": -85000.0, "min_week": 6, "first_negative_week": 3, "negative_weeks": [3, 4, 6]}
    assert "- **Weeks below zero:** 3 (weeks 3, 4 and 6)" in to_briefing_md(_monthly(), runway=runway)
    runway["negative_weeks"] = [3]
    assert "- **Weeks below zero:** 1 (week 3)" in to_briefing_md(_monthly(), runway=runway)
    runway["negative_weeks"] = []
    assert "- **Weeks below zero:** none" in to_briefing_md(_monthly(), runway=runway)


def test_briefing_omits_runway_when_absent():
    md = to_briefing_md(_monthly())
    assert "13-Week Cash Runway" not in md


def test_forecast_to_excel_roundtrip(tmp_path):
    df = _monthly()
    out = tmp_path / "forecast.xlsx"
    forecast_to_excel(df, out)
    assert out.exists()
    back = pd.read_excel(out, sheet_name="Forecast", index_col=0)
    assert len(back) == len(df)
    assert "ending_cash" in back.columns


@pytest.mark.parametrize("name", ["=1+1", "#N/A"])
def test_scenario_labels_are_text_cells(tmp_path, name):
    forecast = pd.DataFrame({"ending_cash": [5]}, index=pd.Index([1], name="week"))
    scenarios = pd.DataFrame(
        {"ending_cash": [5, 7]},
        index=pd.Index(["base", name], name="scenario"),
    )
    path = tmp_path / "forecast.xlsx"
    forecast_to_excel(forecast, path, scenarios)
    workbook = load_workbook(path)
    try:
        label = workbook["Scenarios"]["A3"]
        assert label.value == name
        assert label.data_type == "s"
        assert workbook["Scenarios"]["B3"].value == 7
    finally:
        workbook.close()


def test_briefing_missing_columns_raises():
    import pytest
    bad = pd.DataFrame({"revenue": [1.0]})  # missing ebitda/net_income/ending_cash
    with pytest.raises(ValueError):
        to_briefing_md(bad)


def test_briefing_with_real_cash13_runway():
    from pyfpa.io.loaders import load_cash13_config
    cash13_cfg = load_cash13_config(REPO_ROOT / "examples/ridgeline/cash13.yaml")
    runway = pyfpa.runway_summary(pyfpa.cash13_forecast(cash13_cfg))
    md = to_briefing_md(_monthly(), title="Ridgeline", runway=runway)
    assert "## 13-Week Cash Runway" in md
    # real Ridgeline runway: trough -$146,000 at week 7, first negative week 3
    assert "week 7" in md
    assert "-$146,000" in md


def test_an_empty_forecast_is_refused_rather_than_crashing():
    # Ending cash is read with .iloc[-1], which raised IndexError inside the headline
    # block instead of the ValueError a missing column already gets.
    empty = pd.DataFrame(columns=["revenue", "ebitda", "net_income", "ending_cash"])
    with pytest.raises(ValueError, match="no rows"):
        to_briefing_md(empty)
