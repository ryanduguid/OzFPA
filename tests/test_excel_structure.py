# Copyright 2026 Ryan Duguid
# SPDX-License-Identifier: Apache-2.0

"""Structure checks for model workbooks: layout contract, no recalculation.

verify_workbook proves the numbers. These checks prove the build standard:
inputs styled and confined to Assumptions, formula-only Model rows, a
restricted formula vocabulary, aligned period headers and a checks row.
"""

import zipfile

import pytest

from pyfpa.config.schemas import EntityConfig
from pyfpa.excel.model_workbook import model_to_excel
from pyfpa.excel.structure import verify_structure
from pyfpa.excel.toolkit import INPUT_FONT_COLOR


def _cfg():
    return EntityConfig.model_validate({
        "name": "T", "start_month": "2026-01", "horizon_months": 6, "tax_rate": 0.21,
        "channels": [
            {"name": "A", "annual_revenue": 1_200_000.0, "growth_rate": 0.0,
             "seasonality": [1.0] * 12, "cogs_pct": 0.5},
        ],
        "opex": [{"name": "salaries", "kind": "fixed", "monthly_amount": 30_000.0}],
        "debt": [],
        "working_capital": {"dso_days": 30.0, "dpo_days": 30.0, "dio_days": 30.0},
        "opening_balances": {"cash": 10_000.0},
        "da_monthly": 1_000.0, "capex_monthly": 500.0,
    })


def _build(tmp_path):
    path = tmp_path / "model.xlsx"
    model_to_excel(_cfg(), path)
    return path


def test_faithful_export_passes_structure(tmp_path):
    report = verify_structure(_build(tmp_path))
    assert report.passed, report.failures
    assert report.checks_run > 0


def test_formula_text_is_not_a_calculation_or_a_tie(tmp_path):
    from openpyxl import load_workbook

    path = _build(tmp_path)
    wb = load_workbook(path)
    sheet = wb["Model"]
    sheet["B2"] = "=1"
    sheet["B2"].data_type = "s"
    row = next(cell.row for cell in sheet["A"] if str(cell.value).startswith("check_"))
    for column, text in enumerate(('=IF("B2"="B2",0,0)', "=name_B2", "=1E3", "=XFE1", "=B0"), start=2):
        sheet.cell(row=row, column=column, value=text)
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("value is not a formula ('=1')" in item for item in report.failures)
    assert sum("does not reference the model" in item for item in report.failures) == 5


def test_function_names_in_strings_do_not_count_as_calls(tmp_path):
    from openpyxl import load_workbook

    path = _build(tmp_path)
    wb = load_workbook(path)
    wb["Model"]["B2"] = '=IF(1,"LOG10(","a ""quoted"" SUM(")'
    wb.save(path)
    report = verify_structure(path)
    assert report.passed, report.failures


@pytest.mark.parametrize(("expression", "valid"), [
    ("B3:B5", True), ("'Model'!$B$5:$B$3", True), ("$3:$5", True), ("2:2", True),
    ("B3:B3", False), ("3:3", False), ("B3,B5", False), ("B3+C5", False),
])
def test_check_ranges_include_intermediate_rows(tmp_path, expression, valid):
    from openpyxl import Workbook

    book = Workbook()
    book.active.title = "Assumptions"
    sheet = book.create_sheet("Model")
    sheet["B1"] = "2026-07"
    for row, label in enumerate(("sales", "check_sales", "cost", "check_cost", "check_total"), 2):
        sheet.cell(row, 1, label)
        sheet.cell(row, 2, "=B2" if row > 2 else "=1")
    sheet["B6"] = f"=SUM({expression})"
    path = tmp_path / "weekly.xlsx"
    book.save(path)
    report = verify_structure(path)
    assert report.passed is valid, report.failures


@pytest.mark.parametrize(("formula", "valid"), [
    ("=IF(1,0,#DIV/0!+B3)", False),
    ("=IF(1,0,#VALUE!+B3)", False),
    ("=IF(1,0,#REF!+B3)", False),
    ("=IF(1,0,Summary!#REF!+B3)", False),
    ("=SUM(B3:#DIV/0!,B5)", False),
    ("=IF(1,0,Summary!B3)", True),
    ("=IF(1,0,'#DIV/0'!B3)", True),
])
def test_error_tokens_do_not_count_as_other_sheet_references(tmp_path, formula, valid):
    from openpyxl import Workbook

    book = Workbook()
    book.active.title = "Assumptions"
    sheet = book.create_sheet("Model")
    sheet["B1"] = "2026-07"
    for row, (label, expr) in enumerate(
        (("sales", "=1"), ("check_sales", formula), ("cost", "=1"), ("check_cost", "=B2")),
        start=2,
    ):
        sheet.cell(row, 1, label)
        sheet.cell(row, 2, expr)
    path = tmp_path / "errors.xlsx"
    book.save(path)
    report = verify_structure(path)
    assert report.passed is valid, report.failures


def test_missing_model_sheet_fails(tmp_path):
    from openpyxl import load_workbook
    path = _build(tmp_path)
    wb = load_workbook(path)
    del wb["Model"]
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("Model" in f and "sheet" in f for f in report.failures)


def test_missing_assumptions_sheet_fails(tmp_path):
    from openpyxl import load_workbook
    path = _build(tmp_path)
    wb = load_workbook(path)
    del wb["Assumptions"]
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("Assumptions" in f and "sheet" in f for f in report.failures)


def test_value_typed_over_a_formula_fails(tmp_path):
    from openpyxl import load_workbook
    path = _build(tmp_path)
    wb = load_workbook(path)
    model = wb["Model"]
    labels = {model.cell(row=r, column=1).value: r for r in range(2, model.max_row + 1)}
    model.cell(row=labels["revenue"], column=3, value=123456.0)
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("revenue" in f and "formula" in f for f in report.failures)


def test_forbidden_function_fails(tmp_path):
    from openpyxl import load_workbook
    path = _build(tmp_path)
    wb = load_workbook(path)
    model = wb["Model"]
    labels = {model.cell(row=r, column=1).value: r for r in range(2, model.max_row + 1)}
    model.cell(row=labels["revenue"], column=3, value="=LOG10(100)")
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("LOG10" in f for f in report.failures)


def test_empty_or_duplicate_period_header_fails(tmp_path):
    from openpyxl import load_workbook
    path = _build(tmp_path)
    wb = load_workbook(path)
    model = wb["Model"]
    model.cell(row=1, column=3).value = None
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("header" in f.lower() for f in report.failures)

    path = _build(tmp_path)
    wb = load_workbook(path)
    model = wb["Model"]
    first = model.cell(row=1, column=2).value
    model.cell(row=1, column=4, value=first)
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("duplicate" in f.lower() for f in report.failures)


def test_unlabelled_model_row_fails(tmp_path):
    from openpyxl import load_workbook
    path = _build(tmp_path)
    wb = load_workbook(path)
    model = wb["Model"]
    labels = {model.cell(row=r, column=1).value: r for r in range(2, model.max_row + 1)}
    model.cell(row=labels["revenue"], column=1).value = None
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("label" in f.lower() for f in report.failures)


@pytest.mark.parametrize("expression", ["42", "SUM(1)", "Assumptions!B2+Assumptions!B3"])
def test_defined_input_cannot_be_a_constant_or_calculation(tmp_path, expression):
    from openpyxl import load_workbook
    from openpyxl.workbook.defined_name import DefinedName

    path = _build(tmp_path)
    book = load_workbook(path)
    book.defined_names.add(DefinedName("frozen", attr_text=expression))
    book.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert "input frozen: expected a cell or range on the Assumptions sheet" in report.failures


def test_defined_name_on_the_model_sheet_fails(tmp_path):
    from openpyxl import load_workbook
    from openpyxl.workbook.defined_name import DefinedName
    path = _build(tmp_path)
    wb = load_workbook(path)
    wb.defined_names["sneaky"] = DefinedName(name="sneaky", attr_text="'Model'!$B$2")
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("sneaky" in f and "Assumptions" in f for f in report.failures)


def test_unstyled_input_cell_fails(tmp_path):
    from openpyxl import load_workbook
    from openpyxl.styles import Font
    path = _build(tmp_path)
    wb = load_workbook(path)
    ws = wb["Assumptions"]
    # strip the input colour from the first named driver cell
    for row in range(2, ws.max_row + 1):
        cell = ws.cell(row=row, column=2)
        if cell.value is not None and not isinstance(cell.value, str):
            cell.font = Font(color="FF000000")
            break
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("input" in f.lower() and "colour" in f.lower() for f in report.failures)


def test_input_colour_on_a_model_cell_fails(tmp_path):
    from openpyxl import load_workbook
    from openpyxl.styles import Font
    path = _build(tmp_path)
    wb = load_workbook(path)
    model = wb["Model"]
    labels = {model.cell(row=r, column=1).value: r for r in range(2, model.max_row + 1)}
    model.cell(row=labels["revenue"], column=3).font = Font(color=INPUT_FONT_COLOR)
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("Model" in f and "input" in f.lower() for f in report.failures)


def test_missing_checks_row_fails(tmp_path):
    from openpyxl import load_workbook
    path = _build(tmp_path)
    wb = load_workbook(path)
    model = wb["Model"]
    for r in range(2, model.max_row + 1):
        label = model.cell(row=r, column=1).value
        if isinstance(label, str) and label.startswith("check_"):
            model.cell(row=r, column=1, value=label.replace("check_", "tie_"))
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("check_" in f for f in report.failures)


def test_formula_on_an_input_cell_fails(tmp_path):
    from openpyxl import load_workbook
    path = _build(tmp_path)
    wb = load_workbook(path)
    ws = wb["Assumptions"]
    for row in range(2, ws.max_row + 1):
        cell = ws.cell(row=row, column=2)
        if cell.value is not None and not isinstance(cell.value, str):
            cell.value = "=1+1"
            break
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("input" in f.lower() and "formula" in f.lower() for f in report.failures)


def test_non_numeric_input_cell_fails(tmp_path):
    from openpyxl import load_workbook
    path = _build(tmp_path)
    wb = load_workbook(path)
    ws = wb["Assumptions"]
    for row in range(2, ws.max_row + 1):
        cell = ws.cell(row=row, column=2)
        if cell.value is not None and not isinstance(cell.value, str):
            cell.value = None
            break
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("is not a number" in f for f in report.failures)


def test_lowercase_forbidden_function_fails(tmp_path):
    from openpyxl import load_workbook
    path = _build(tmp_path)
    wb = load_workbook(path)
    model = wb["Model"]
    labels = {model.cell(row=r, column=1).value: r for r in range(2, model.max_row + 1)}
    model.cell(row=labels["revenue"], column=3, value="=log10(100)")
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("log10" in f for f in report.failures)


def test_unnamed_numeric_driver_fails(tmp_path):
    from openpyxl import load_workbook
    path = _build(tmp_path)
    wb = load_workbook(path)
    ws = wb["Assumptions"]
    ws.cell(row=ws.max_row + 1, column=2, value=42.0)
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("not covered by a named input" in f for f in report.failures)


def test_formatting_only_cells_do_not_expand_the_model(tmp_path):
    from openpyxl import load_workbook
    from openpyxl.styles import Font
    path = _build(tmp_path)
    wb = load_workbook(path)
    model = wb["Model"]
    far = model.cell(row=model.max_row + 5, column=model.max_column + 3)
    far.font = Font(color=INPUT_FONT_COLOR)
    wb.save(path)
    report = verify_structure(path)
    assert report.passed, report.failures


def test_sparse_checks_preserve_diagnostics_without_filling_blanks(tmp_path, monkeypatch):
    from openpyxl import load_workbook
    from openpyxl.styles import Font
    from openpyxl.worksheet.formula import DataTableFormula

    path = _build(tmp_path)
    wb = load_workbook(path)
    wb["Model"]["Z1000"].font = Font(bold=True)
    assumptions = wb["Assumptions"]
    assumptions["Z1000"] = 12
    assumptions["A900"] = 34
    hidden = wb.create_sheet("Hidden")
    hidden.sheet_state = "hidden"
    hidden.merge_cells("B2:D2")
    hidden["Z1000"] = DataTableFormula(ref="Z1000:Z1001", r1="A1")
    wb.save(path)

    loaded = load_workbook(path)
    monkeypatch.setattr("pyfpa.excel.structure.load_workbook", lambda _: loaded)
    report = verify_structure(path)
    assert not report.passed
    assert report.failures == [
        "Assumptions!A900: numeric driver is not covered by a named input",
        "Assumptions!Z1000: numeric driver is not covered by a named input",
        "Hidden!Z1000: what-if Data Table formula is not allowed",
    ]
    for sheet in ("Model", "Assumptions", "Hidden"):
        assert (800, 20) not in loaded[sheet]._cells


def test_check_row_of_literal_zeros_fails(tmp_path):
    from openpyxl import load_workbook
    path = _build(tmp_path)
    wb = load_workbook(path)
    model = wb["Model"]
    labels = {model.cell(row=r, column=1).value: r for r in range(2, model.max_row + 1)}
    check_row = next(r for label, r in labels.items()
                     if isinstance(label, str) and label.startswith("check_"))
    for col in range(2, model.max_column + 1):
        model.cell(row=check_row, column=col, value="=0")
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("does not reference the model" in f for f in report.failures)


def test_check_row_referencing_only_check_rows_fails(tmp_path):
    from openpyxl import load_workbook
    path = _build(tmp_path)
    wb = load_workbook(path)
    model = wb["Model"]
    labels = {model.cell(row=r, column=1).value: r for r in range(2, model.max_row + 1)}
    check_row = next(r for label, r in labels.items()
                     if isinstance(label, str) and label.startswith("check_"))
    model.cell(row=check_row, column=3, value=f"=B{check_row}")
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("does not reference the model" in f for f in report.failures)


def test_a_model_sheet_with_no_month_columns_fails(tmp_path):
    from openpyxl import Workbook

    wb = Workbook()
    wb.active.title = "Assumptions"
    model = wb.create_sheet("Model")
    model.cell(row=2, column=1, value="revenue")
    path = tmp_path / "bare.xlsx"
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed  # nosec B101: pytest outcome assertion
    assert "Model sheet has no month columns" in report.failures  # nosec B101: pytest outcome assertion


def test_a_calculation_cell_whose_font_has_no_colour_passes(tmp_path):
    from openpyxl import load_workbook
    from openpyxl.styles import Font

    path = _build(tmp_path)
    wb = load_workbook(path)
    wb["Model"].cell(row=2, column=2).font = Font(bold=True)
    wb.save(path)
    assert load_workbook(path)["Model"].cell(row=2, column=2).font.color is None  # nosec B101: pytest outcome assertion
    report = verify_structure(path)
    assert report.passed, report.failures  # nosec B101: pytest outcome assertion


@pytest.mark.parametrize(
    "builtin_name",
    [
        "_xlnm.Print_Area",
        "_XLNM.Print_Area",
        "_xlnm.Print_Titles",
        "_XLNM.Print_Titles",
        "_xlnm._FilterDatabase",
        "_XLNM._FILTERDATABASE",
        "_xlnm.Criteria",
        "_XLNM.Criteria",
        "_xlnm.Database",
        "_XLNM.DATABASE",
        "_xlnm.Extract",
        "_XLNM.Extract",
        "_xlnm.Consolidate_Area",
        "_XLNM.Consolidate_Area",
        "_xlnm.Sheet_Title",
        "_XLNM.Sheet_Title",
    ],
)
def test_builtin_sheet_scoped_defined_names_pass(tmp_path, builtin_name):
    from openpyxl import load_workbook
    from openpyxl.workbook.defined_name import DefinedName

    path = _build(tmp_path)
    wb = load_workbook(path)
    wb["Assumptions"].print_area = "A1:B5"
    wb["Assumptions"].print_title_rows = "1:1"
    wb["Model"].defined_names.add(
        DefinedName(name=builtin_name, attr_text="'Model'!$A$1:$B$5")
    )
    wb.save(path)
    report = verify_structure(path)
    assert report.passed, report.failures


def test_sheet_scoped_defined_name_shadowing_workbook_name_fails(tmp_path):
    from openpyxl import load_workbook
    from openpyxl.workbook.defined_name import DefinedName

    path = _build(tmp_path)
    wb = load_workbook(path)
    existing = next(iter(wb.defined_names))
    wb["Model"].defined_names.add(
        DefinedName(name=existing.upper(), attr_text="'Model'!$B$2")
    )
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any(
        "Model" in f and existing.upper() in f and "shadows" in f
        for f in report.failures
    )


def test_unexpected_sheet_scoped_defined_name_fails(tmp_path):
    from openpyxl import load_workbook
    from openpyxl.workbook.defined_name import DefinedName

    path = _build(tmp_path)
    wb = load_workbook(path)
    wb["Assumptions"].defined_names.add(
        DefinedName(name="local_override", attr_text="'Assumptions'!$B$2")
    )
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any(
        "Assumptions" in f and "local_override" in f and "sheet-scoped" in f
        for f in report.failures
    )


def test_array_formula_cannot_stand_in_for_a_monthly_calculation(tmp_path):
    from openpyxl import load_workbook
    from openpyxl.worksheet.formula import ArrayFormula

    path = _build(tmp_path)
    wb = load_workbook(path)
    wb["Model"]["C2"] = ArrayFormula(ref="C2", text="=SUM(C3:C4)")
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("month 2: value is not a formula ('array formula')" in f for f in report.failures)


def test_data_table_formula_fails(tmp_path):
    from openpyxl import load_workbook
    from openpyxl.worksheet.formula import DataTableFormula

    path = _build(tmp_path)
    wb = load_workbook(path)
    wb["Assumptions"]["E2"] = DataTableFormula(ref="E2:F3", r1="A1", r2="A2")
    wb["Model"]["C2"] = DataTableFormula(ref="C2:D3", r1="B2")
    hidden = wb.create_sheet("HiddenCalc")
    hidden.sheet_state = "hidden"
    hidden["B4"] = DataTableFormula(ref="B4:C5", r1="A1")
    wb.save(path)
    report = verify_structure(path)
    assert not report.passed
    assert any("Assumptions!E2" in f and "Data Table" in f for f in report.failures)
    assert any("Model!C2" in f and "Data Table" in f for f in report.failures)
    assert any("HiddenCalc!B4" in f and "Data Table" in f for f in report.failures)
    assert any("value is not a formula ('what-if Data Table')" in f for f in report.failures)


def test_moved_stylesheet_and_corrupt_workbook_return_structure_failure(tmp_path):
    source = _build(tmp_path)
    moved = tmp_path / "moved-styles.xlsx"
    moved_styles = False
    rewrote_rels = False
    with zipfile.ZipFile(source, "r") as src, zipfile.ZipFile(moved, "w") as dst:
        for info in src.infolist():
            name = info.filename
            data = src.read(name)
            if name == "xl/styles.xml":
                name = "xl/custom/styles.xml"
                moved_styles = True
            elif name == "xl/_rels/workbook.xml.rels":
                raw = data.decode("utf-8")
                updated = raw.replace("styles.xml", "custom/styles.xml")
                assert updated != raw
                data = updated.encode("utf-8")
                rewrote_rels = True
            dst.writestr(name, data)
    assert moved_styles and rewrote_rels
    report = verify_structure(moved)
    assert not report.passed
    assert report.checks_run == 1
    assert len(report.failures) == 1
    assert "workbook could not be loaded: IndexError:" in report.failures[0]

    broken = tmp_path / "broken.xlsx"
    broken.write_bytes(b"not a zip workbook")
    broken_report = verify_structure(broken)
    assert not broken_report.passed
    assert broken_report.checks_run == 1
    assert len(broken_report.failures) == 1
    assert "workbook could not be loaded: BadZipFile:" in broken_report.failures[0]
