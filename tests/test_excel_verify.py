import pytest

pytest.importorskip("formulas")

from pyfpa.config.schemas import EntityConfig
from pyfpa.excel.model_workbook import model_to_excel
from pyfpa.excel.verify import verify_workbook
from pyfpa.models.cashflow import cashflow_from_config


def _simple_cfg():
    return EntityConfig.model_validate({
        "name": "T", "start_month": "2026-01", "horizon_months": 6, "tax_rate": 0.0,
        "channels": [{"name": "A", "annual_revenue": 120_000.0, "growth_rate": 0.0,
                      "seasonality": [1.0] * 12, "cogs_pct": 0.5}],
        "opex": [], "debt": [],
        "working_capital": {"dso_days": 0.0, "dpo_days": 0.0, "dio_days": 0.0},
        "opening_balances": {"cash": 0.0},
    })


def test_verify_passes_on_faithful_workbook(tmp_path):
    cfg = _simple_cfg()
    path = tmp_path / "m.xlsx"
    model_to_excel(cfg, path)
    report = verify_workbook(path, cashflow_from_config(cfg))
    assert report.passed, report.failures


def test_verify_fails_on_corrupted_formula(tmp_path):
    from openpyxl import load_workbook
    cfg = _simple_cfg()
    path = tmp_path / "m.xlsx"
    model_to_excel(cfg, path)
    wb = load_workbook(path)
    model = wb["Model"]
    labels = {model.cell(row=r, column=1).value: r for r in range(2, model.max_row + 1)}
    model.cell(row=labels["gross_profit"], column=3, value="=1234567")
    wb.save(path)
    report = verify_workbook(path, cashflow_from_config(cfg))
    assert not report.passed
    assert any("gross_profit" in f for f in report.failures)


def test_missing_formulas_dependency_message():
    import builtins

    import pyfpa.excel.verify as v
    real_import = builtins.__import__

    def fake_import(name, *args, **kwargs):
        if name == "formulas":
            raise ImportError("nope")
        return real_import(name, *args, **kwargs)

    builtins.__import__ = fake_import
    try:
        with pytest.raises(RuntimeError, match="pip install formulas"):
            v._load_formulas()
    finally:
        builtins.__import__ = real_import


def test_verify_fails_cleanly_on_excel_error_cell(tmp_path):
    # an errored cell (#DIV/0!) must produce a failing report, never a crash
    from openpyxl import load_workbook
    cfg = _simple_cfg()
    path = tmp_path / "m.xlsx"
    model_to_excel(cfg, path)
    wb = load_workbook(path)
    model = wb["Model"]
    labels = {model.cell(row=r, column=1).value: r for r in range(2, model.max_row + 1)}
    model.cell(row=labels["gross_profit"], column=3, value="=1/0")
    wb.save(path)
    report = verify_workbook(path, cashflow_from_config(cfg))
    assert not report.passed
    assert any("error" in f.lower() for f in report.failures)


def test_verify_fails_when_a_required_output_is_missing(tmp_path):
    # F070: renaming a required line used to remove it from the comparison, so a
    # workbook missing that output still reported passed.
    from openpyxl import load_workbook
    cfg = _simple_cfg()
    path = tmp_path / "m.xlsx"
    model_to_excel(cfg, path)
    expected = cashflow_from_config(cfg)
    wb = load_workbook(path)
    model = wb["Model"]
    labels = {model.cell(row=r, column=1).value: r for r in range(2, model.max_row + 1)}
    row = labels["ending_cash"]
    model.cell(row=row, column=1, value="ending_cash_renamed")
    for m in range(len(expected.index)):
        model.cell(row=row, column=2 + m, value=-1_000_000.0)
    wb.save(path)
    report = verify_workbook(path, expected)
    assert not report.passed
    assert any("ending_cash: required output missing" in f for f in report.failures)


def test_verify_fails_when_a_check_row_is_non_zero(tmp_path):
    # a check_ row is the workbook's own tie-out: a non-zero month fails the
    # verification even when every engine line still matches
    from openpyxl import load_workbook
    cfg = _simple_cfg()
    path = tmp_path / "m.xlsx"
    model_to_excel(cfg, path)
    wb = load_workbook(path)
    model = wb["Model"]
    rows = [
        r for r in range(2, model.max_row + 1)
        if isinstance(model.cell(row=r, column=1).value, str)
        and model.cell(row=r, column=1).value.startswith("check_")
    ]
    model.cell(row=rows[0], column=3, value="=123")
    wb.save(path)
    report = verify_workbook(path, cashflow_from_config(cfg))
    assert not report.passed
    assert any("check" in f and "non-zero" in f for f in report.failures)


def test_verify_reports_a_non_numeric_check_result(tmp_path):
    # a check row that stops returning a number must fail cleanly, never crash
    from openpyxl import load_workbook
    cfg = _simple_cfg()
    path = tmp_path / "m.xlsx"
    model_to_excel(cfg, path)
    wb = load_workbook(path)
    model = wb["Model"]
    rows = [
        r for r in range(2, model.max_row + 1)
        if isinstance(model.cell(row=r, column=1).value, str)
        and model.cell(row=r, column=1).value.startswith("check_")
    ]
    model.cell(row=rows[0], column=3, value='="boom"')
    wb.save(path)
    report = verify_workbook(path, cashflow_from_config(cfg))
    assert not report.passed
    assert any("expected 0" in f for f in report.failures)


def test_verify_fails_when_the_expected_periods_do_not_match(tmp_path):
    # F070: months were compared by position, so a request for a different year
    # passed against an unchanged workbook.
    import pandas as pd
    cfg = _simple_cfg()
    path = tmp_path / "m.xlsx"
    model_to_excel(cfg, path)
    expected = cashflow_from_config(cfg)
    shifted = expected.copy()
    shifted.index = pd.period_range("2027-01", periods=len(expected.index), freq="M")
    report = verify_workbook(path, shifted)
    assert not report.passed
    assert any("workbook header" in f for f in report.failures)
    # Control: the same frame on its own periods still verifies.
    assert verify_workbook(path, expected).passed


def test_verify_accepts_datetime_month_headers(tmp_path):
    # A company exporter may write month start datetimes rather than period
    # strings; the period check must read both.
    from openpyxl import load_workbook
    cfg = _simple_cfg()
    path = tmp_path / "m.xlsx"
    model_to_excel(cfg, path)
    expected = cashflow_from_config(cfg)
    wb = load_workbook(path)
    model = wb["Model"]
    for m, period in enumerate(expected.index):
        model.cell(row=1, column=2 + m, value=period.start_time.to_pydatetime())
    wb.save(path)
    assert verify_workbook(path, expected).passed


def _labelled_rows(model):
    return {model.cell(row=r, column=1).value: r for r in range(2, model.max_row + 1)}


def test_verify_reports_a_blank_header_and_unevaluated_cells(tmp_path):
    # A blank header, a required line with no cells at all and a blank check
    # month each fail by name; none is skipped.
    from openpyxl import load_workbook
    cfg = _simple_cfg()
    path = tmp_path / "m.xlsx"
    model_to_excel(cfg, path)
    expected = cashflow_from_config(cfg)
    wb = load_workbook(path)
    model = wb["Model"]
    labels = _labelled_rows(model)
    model.cell(row=1, column=7).value = None
    model.cell(row=labels["check_cash_roll"], column=3).value = None
    model.cell(row=model.max_row + 1, column=1, value="extra_line")
    # A check row the Checks sheet does not read is never evaluated.
    model.cell(row=model.max_row + 1, column=1, value="check_unlisted")
    wb.save(path)
    expected["extra_line"] = 0.0
    report = verify_workbook(path, expected)
    assert not report.passed  # nosec B101: pytest outcome assertion
    assert "month 6: workbook header '' vs expected '2026-06'" in report.failures  # nosec B101: pytest outcome assertion
    assert any(f.startswith("extra_line month 1: cell not evaluated") for f in report.failures)  # nosec B101: pytest outcome assertion
    # The Checks sheet reads the blank cell, so it evaluates as empty rather than going missing.
    assert "check_cash_roll month 2: check returned empty, expected 0" in report.failures  # nosec B101: pytest outcome assertion
    assert any(f.startswith("check_unlisted month 1: cell not evaluated") for f in report.failures)  # nosec B101: pytest outcome assertion


@pytest.mark.parametrize(
    "ref",
    [
        "A1:A1", "$A$1:Z50", "Z50:A1", "A:A", "2:3", "C", "4", "A0:B2",
        "Z1048576:A1048577", "A1048578:B1048577",
    ],
)
def test_override_rejects_ranges_without_creating_cells(monkeypatch, ref):
    import pandas as pd
    from openpyxl import Workbook

    wb = Workbook()
    ws = wb.active
    ws["A1"] = 1
    ws["Z50"] = 2
    monkeypatch.setattr("pyfpa.excel.verify.load_workbook", lambda _: wb)
    target = f"'Sheet'!{ref}"
    with pytest.raises(ValueError) as error:
        verify_workbook("unused.xlsx", pd.DataFrame({"amount": [1]}), inputs={target: 8})
    assert str(error.value) == f"input {target!r} is not an existing value cell"
    assert len(ws._cells) == 2


@pytest.mark.parametrize("ref", ["$", "0", "0:0", "A0", "A:", "A:B2", "A1048576:A1048577", "1048578"])
def test_override_preserves_coordinate_errors(ref):
    from openpyxl import Workbook

    from pyfpa.excel.verify import _input_cell

    ws = Workbook().active
    with pytest.raises((IndexError, ValueError)) as original:
        _ = ws[ref.replace("$", "")]
    with pytest.raises(type(original.value)) as error:
        _input_cell(ws, ref)
    assert str(error.value) == str(original.value)


def test_sparse_model_labels_match_dense_order_and_last_duplicate():
    from openpyxl import Workbook
    from openpyxl.styles import Font

    from pyfpa.excel.verify import _model_labels

    ws = Workbook().active
    ws["A1"] = "header"
    ws["A6"] = "check_first"
    ws["A5"] = "check_second"
    ws["A2"] = "check_first"
    ws["Z100"].font = Font(bold=True)
    assert list(_model_labels(ws).items()) == [("check_first", 6), (None, 100), ("check_second", 5)]
    assert (99, 1) not in ws._cells


@pytest.fixture
def formula_model(monkeypatch):
    from types import SimpleNamespace

    import pyfpa.excel.verify as v

    model = v._load_formulas().ExcelModel()
    monkeypatch.setattr(v, "_load_formulas", lambda: SimpleNamespace(ExcelModel=lambda: model))
    return model


def test_sparse_formula_scan_keeps_referenced_blanks_and_overrides(tmp_path, formula_model):
    import pandas as pd
    from formulas.excel import BOOK
    from openpyxl import Workbook
    from openpyxl.styles import Font
    from openpyxl.worksheet.formula import ArrayFormula

    path = tmp_path / "sparse.xlsx"
    wb = Workbook()
    model = wb.active
    model.title = "Model"
    model["A2"] = "amount"
    model["B1"] = "2026-01"
    model["B2"] = ArrayFormula("B2:B2", "=SUM(Sparse!A2:A4)+Sparse!D5+IF(ISBLANK(Empty!A1),0,100)")
    sparse = wb.create_sheet("Sparse")
    sparse.sheet_state = "hidden"
    sparse["A2"] = 2
    sparse["A4"] = 5
    sparse.merge_cells("C5:D5")
    sparse["C5"] = 99
    sparse["Z100"].font = Font(bold=True)
    wb.create_sheet("Empty")
    wb.save(path)

    expected = pd.DataFrame({"amount": [10.0]}, index=["2026-01"])
    report = verify_workbook(path, expected, inputs={"Sparse!A4": 8})
    assert report.passed, report.failures
    loaded = formula_model.books[path.name.upper()][BOOK]
    assert (80, 20) not in loaded["Sparse"]._cells
    with pytest.raises(ValueError, match="not an existing value cell"):
        verify_workbook(path, expected, inputs={"Sparse!A3": 8})


@pytest.mark.parametrize("raw", [None, float("nan")])
def test_verify_reports_a_cell_that_evaluates_to_nothing(tmp_path, formula_model, raw):
    # The formulas engine can hand back None or NaN for a cell; that is a
    # failure, never a silent match.
    import types

    from openpyxl import load_workbook

    cfg = _simple_cfg()
    path = tmp_path / "m.xlsx"
    model_to_excel(cfg, path)
    row = _labelled_rows(load_workbook(path)["Model"])["gross_profit"]
    calculate = formula_model.calculate

    def with_empty_cell(**kwargs):
        solution = dict(calculate(**kwargs))
        solution[f"'[m.xlsx]MODEL'!C{row}"] = types.SimpleNamespace(value=[[raw]])
        return solution

    formula_model.calculate = with_empty_cell
    report = verify_workbook(path, cashflow_from_config(cfg))
    assert not report.passed  # nosec B101: pytest outcome assertion
    assert "gross_profit month 2: workbook returned NaN/None" in report.failures  # nosec B101: pytest outcome assertion
