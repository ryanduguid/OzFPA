use super::*;
use rust_xlsxwriter::{Format, Workbook};

use crate::workbook::INPUT_COLOUR;
use crate::workbook_tests::edit_part;

fn model() -> Workbook {
    let mut book = Workbook::new();
    let input = Format::new().set_font_color(INPUT_COLOUR);
    let assumptions = book.add_worksheet().set_name("Assumptions").unwrap();
    assumptions
        .write_number_with_format(1, 1, 10, &input)
        .unwrap();
    assumptions
        .write_number_with_format(1, 2, 12, &input)
        .unwrap();
    book.define_name("drivers", "'Assumptions'!$B$2:$C$2")
        .unwrap();
    let sheet = book.add_worksheet().set_name("Model").unwrap();
    sheet.write_string(0, 1, "2026-01").unwrap();
    sheet.write_string(1, 0, "revenue").unwrap();
    sheet.write_formula(1, 1, "=SUM(drivers)").unwrap();
    sheet.write_string(2, 0, "check_sales").unwrap();
    sheet.write_formula(2, 1, "=B2-SUM(drivers)").unwrap();
    book
}

fn report(mut book: Workbook) -> StructureReport {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("model.xlsx");
    book.save(&path).unwrap();
    verify_structure(&path).unwrap()
}

#[test]
fn model_with_quoted_range_and_a_real_tie_passes() {
    let checked = report(model());
    assert!(checked.passed, "{checked:?}");
    assert_eq!(checked.checks_run, 20);
}

#[test]
fn missing_model_sheets_stop_further_checks() {
    let checked = report(Workbook::new());
    assert!(!checked.passed);
    assert_eq!(checked.checks_run, 2);
    assert_eq!(
        checked.failures,
        ["Assumptions sheet is missing", "Model sheet is missing"]
    );
}

#[test]
fn a_dense_paste_keeps_every_finding_and_sparse_gaps_are_bounded() {
    let mut book = model();
    let sheet = book.worksheet_from_name("Model").unwrap();
    for col in 1..=120 {
        sheet.write_string(0, col, format!("month {col}")).unwrap();
    }
    for row in 1..=120 {
        sheet.write_string(row, 0, format!("check_{row}")).unwrap();
        for col in 1..=120 {
            sheet.write_number(row, col, 42).unwrap();
        }
    }
    let dense = report(book);
    assert!(!dense.passed);
    assert_eq!(dense.failures.len(), 14_400);
    assert!(
        dense
            .failures
            .last()
            .unwrap()
            .contains("check_120 month 120")
    );

    for (row, col) in [(1_048_575, 1), (1, 10_001)] {
        let mut book = model();
        book.worksheet_from_name("Model")
            .unwrap()
            .write_number(row, col, 1)
            .unwrap();
        let sparse = report(book);
        assert!(!sparse.passed);
        assert_eq!(sparse.failures.len(), 10_001);
        assert!(sparse.failures.last().unwrap().contains("Remaining gaps"));
    }
}

#[test]
fn headings_calculations_and_unused_drivers_fail_in_sheet_order() {
    let mut book = model();
    let sheet = book.worksheet_from_name("Model").unwrap();
    sheet.write_string(0, 2, " 2026-01 ").unwrap();
    sheet.write_formula(1, 1, "=log10(2)").unwrap();
    sheet
        .write_formula_with_format(1, 2, "=1", &Format::new().set_font_color(INPUT_COLOUR))
        .unwrap();
    sheet.write_formula(2, 2, "=0").unwrap();
    let inputs = book.worksheet_from_name("Assumptions").unwrap();
    inputs.write_number(1, 1, 2).unwrap();
    inputs.write_formula(1, 2, "=1").unwrap();
    inputs.write_number(2, 1, 99).unwrap();
    let checked = report(book);
    assert_eq!(
        checked.failures,
        [
            "Model header month 2: duplicate period label '2026-01'",
            "Model revenue month 1: forbidden function log10 in =log10(2)",
            "Model revenue month 2: calculation cell carries the input colour",
            "Model check_sales month 2: check does not reference the model (=0)",
            "input drivers (Assumptions!$B$2:$C$2): is not styled as an input (font colour 0000FF)",
            "input drivers (Assumptions!$B$2:$C$2): contains a formula; drivers hold values",
            "Assumptions!B3: numeric driver is not covered by a named input",
        ]
    );
}

#[test]
fn calculated_and_constant_names_are_not_drivers() {
    for expression in ["42", "SUM(1)", "Assumptions!B2+Assumptions!B3"] {
        let mut book = model();
        book.define_name("frozen", expression).unwrap();
        assert_eq!(
            report(book).failures,
            ["input frozen: expected a cell or range on the Assumptions sheet"]
        );
    }
}

#[test]
fn names_check_their_scope_and_every_area() {
    let mut book = model();
    book.define_name("Model!DRIVERS", "Model!$B$2").unwrap();
    book.define_name("Model!override_input", "Model!$B$3")
        .unwrap();
    book.define_name("monthly", "'Assumptions'!$B$2,'Assumptions'!$B$4")
        .unwrap();
    book.define_name("offset", "'Model'!$B$2").unwrap();
    let checked = report(book);
    assert_eq!(
        checked.failures,
        [
            "input monthly (Assumptions!$B$4): is not a number",
            "input offset: drivers must live on the Assumptions sheet, found [('Model', '$B$2')]",
            "Model: sheet-scoped defined name 'DRIVERS' shadows a workbook-scoped defined name",
            "Model: sheet-scoped defined name 'override_input' is not allowed; drivers must be workbook-scoped on the Assumptions sheet",
        ]
    );
}

#[test]
fn reads_workbook_relationships_and_hidden_tables() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("model.xlsx");
    let mut book = model();
    book.add_worksheet()
        .set_name("Keldagrim")
        .unwrap()
        .set_hidden(true);
    edit_part(book, &path, "xl/worksheets/sheet3.xml", |_| {
        Some(
        r#"<worksheet><sheetData><row r="4"><c r="B4"><f t="dataTable" ref="B4:C5" r1="A1"/><v>42</v></c></row></sheetData></worksheet>"#.into()
    )
    });
    let checked = verify_structure(&path).unwrap();
    assert_eq!(
        checked.failures,
        ["Keldagrim!B4: what-if Data Table formula is not allowed"]
    );
    let mut book = model();
    book.add_worksheet().set_name("Plot").unwrap();
    edit_part(book, &path, "xl/_rels/workbook.xml.rels", |rels| {
        Some(rels.replace(
            "/worksheet\" Target=\"worksheets/sheet3.xml",
            "/chartsheet\" Target=\"worksheets/sheet3.xml",
        ))
    });
    let chart = verify_structure(&path).unwrap();
    assert!(chart.passed);
    assert_eq!(chart.checks_run, 20);
}

#[test]
fn a_format_without_a_value_does_not_extend_the_months() {
    let mut book = model();
    let sheet = book.worksheet_from_name("Model").unwrap();
    sheet
        .write_blank(20, 27, &Format::new().set_bold())
        .unwrap();
    sheet.set_print_area(0, 0, 3, 4).unwrap();
    let result = report(book);
    assert!(result.passed);
    assert_eq!(result.checks_run, 20);
}

#[test]
fn empty_gapped_and_array_models_report_layout_errors() {
    let mut book = Workbook::new();
    book.add_worksheet().set_name("Assumptions").unwrap();
    book.add_worksheet().set_name("Model").unwrap();
    let empty = report(book);
    assert_eq!(empty.failures.len(), 2);
    assert!(empty.failures[0].contains("no month columns"));
    assert!(empty.failures[1].contains("no check_ row"));
    let mut book = model();
    let sheet = book.worksheet_from_name("Model").unwrap();
    sheet
        .write_array_formula(1, 1, 1, 1, "=SUM(B4:B5)")
        .unwrap();
    sheet.write_number(1, 2, 12).unwrap();
    let result = report(book);
    assert_eq!(
        result.failures[0],
        "Model header month 2: empty period label"
    );
    assert!(result.failures[1].contains("array formula"));
    assert!(result.failures[2].contains("not a formula (12)"));
    assert!(result.failures[3].contains("not a formula (None)"));
}

#[test]
fn workbook_with_unmatched_cells_or_names_cannot_pass() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("model.xlsx");
    model().save(&path).unwrap();
    let mut reader = Xlsx::new(BufReader::new(File::open(&path).unwrap())).unwrap();
    for axis in ["names", "cells", "metadata"] {
        let mut info = xml::read(&mut File::open(&path).unwrap()).unwrap();
        match axis {
            "names" => info.scopes.clear(),
            "cells" => info.sheets[1].clear(),
            _ => info.sheets[1].push(xml::CellInfo::default()),
        }
        assert!(check_workbook(&mut reader, info).is_err(), "{axis}");
    }
}

#[test]
fn a_missing_stylesheet_allows_only_default_cell_styles() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("model.xlsx");
    for (book, styled) in [(Workbook::new(), false), (model(), true)] {
        edit_part(book, &path, "xl/_rels/workbook.xml.rels", |xml| {
            Some(xml.replace("/styles\"", "/other\""))
        });
        let result = verify_structure(&path);
        if styled {
            assert!(result.unwrap_err().contains("invalid workbook cell style"));
        } else {
            assert_eq!(result.unwrap().checks_run, 2);
        }
    }
}

#[test]
fn implicit_cell_after_last_column_is_out_of_bounds() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("model.xlsx");
    edit_part(model(), &path, "xl/worksheets/sheet2.xml", |xml| {
        Some(xml.replacen(
            "</row>",
            r#"<c r="XFD1"><v>1</v></c><c><v>2</v></c></row>"#,
            1,
        ))
    });
    assert!(
        verify_structure(&path)
            .unwrap_err()
            .contains("cell outside Excel bounds on Model")
    );
}

#[test]
fn invalid_or_incomplete_workbook_parts_cannot_pass() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("model.xlsx");
    for (part, from, to) in [
        ("workbook.xml", "r:id=", "r:other="),
        (
            "workbook.xml",
            "<definedName name=",
            "<definedName localSheetId=\"bad\" name=",
        ),
        ("workbook.xml", "</workbook>", ""),
        ("styles.xml", "fontId=\"1\"", "fontId=\"bad\""),
        ("worksheets/sheet1.xml", "s=\"1\"", "s=\"bad\""),
        ("_rels/workbook.xml.rels", "Id=\"rId2\"", "Id=\"rId1\""),
    ] {
        edit_part(model(), &path, &format!("xl/{part}"), |xml| {
            assert!(xml.contains(from), "{part} lacks {from}");
            Some(xml.replacen(from, to, 1))
        });
        assert!(verify_structure(&path).is_err(), "{part} {from}");
    }
    edit_part(model(), &path, "xl/styles.xml", |xml| {
        Some(
            xml.replace("<fonts ", "<other ")
                .replace("</fonts>", "</other>"),
        )
    });
    assert!(
        verify_structure(&path)
            .unwrap_err()
            .contains("invalid workbook font index")
    );
    for address in ["XFE1", "A1048577", "B2"] {
        edit_part(model(), &path, "xl/worksheets/sheet2.xml", |xml| {
            Some(xml.replace("r=\"B3\"", &format!("r=\"{address}\"")))
        });
        assert!(verify_structure(&path).is_err(), "{address}");
    }
}

#[test]
fn workbook_ranges_reject_ambiguous_names_and_invalid_bounds() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("model.xlsx");
    edit_part(model(), &path, "xl/workbook.xml", |xml| {
        Some(xml.replace(
            "</definedNames>",
            r#"<definedName name="DRIVERS">Assumptions!B2</definedName></definedNames>"#,
        ))
    });
    assert!(
        verify_structure(&path)
            .unwrap_err()
            .contains("duplicate workbook name")
    );
    for range in ["XFE2", "C2:B2", "B0"] {
        let mut book = model();
        book.define_name("bad", &format!("'Assumptions'!{range}"))
            .unwrap();
        book.save(&path).unwrap();
        assert!(verify_structure(&path).is_err(), "{range}");
    }
    let mut book = model();
    book.define_name("missing", "Assumptions!D1:D1048576,Assumptions!E1:E1048576")
        .unwrap();
    let result = report(book);
    assert!(!result.passed);
    assert_eq!(result.failures.len(), 10_001);
}

#[test]
fn only_real_references_and_function_calls_count() {
    let mut book = model();
    let sheet = book.worksheet_from_name("Model").unwrap();
    sheet
        .write_formula(1, 1, r#"=IF(1,"LOG10(","a ""quoted"" SUM(")"#)
        .unwrap();
    sheet.write_formula(2, 1, "=name_B2+1E3+XFE1+B0").unwrap();
    let checked = report(book);
    assert_eq!(
        checked.failures,
        ["Model check_sales month 1: check does not reference the model (=name_B2+1E3+XFE1+B0)"]
    );
}

#[test]
fn check_ranges_include_intermediate_rows() {
    let checks = HashSet::from([2, 4, 5]);
    for expression in [
        "B3:B5",
        "'Model'!$B$5:$B$3",
        "$3:$5",
        "2:2",
        "Assumptions!B3",
    ] {
        assert!(
            formula_parts(&format!("=SUM({expression})"), &checks).1,
            "{expression}"
        );
    }
    for expression in ["B3:B3", "3:3", "B3,B5", "B3+C5", "Model!B3", "A0", "XFE1"] {
        assert!(
            !formula_parts(&format!("=SUM({expression})"), &checks).1,
            "{expression}"
        );
    }
}

#[test]
fn error_tokens_do_not_count_as_other_sheet_references() {
    let checks = HashSet::from([2, 4]);
    for formula in [
        "=IF(1,0,#DIV/0!+B3)",
        "=IF(1,0,#VALUE!+B3)",
        "=IF(1,0,#REF!+B3)",
        "=IF(1,0,Summary!#REF!+B3)",
        "=SUM(B3:#DIV/0!,B5)",
    ] {
        assert!(!formula_parts(formula, &checks).1, "{formula}");
    }
    for formula in ["=IF(1,0,Summary!B3)", "=IF(1,0,'#DIV/0'!B3)"] {
        assert!(formula_parts(formula, &checks).1, "{formula}");
    }
    let mut book = model();
    book.worksheet_from_name("Model")
        .unwrap()
        .write_formula(2, 1, "=IF(1,0,#DIV/0!+B3)")
        .unwrap();
    let checked = report(book);
    assert_eq!(
        checked.failures,
        ["Model check_sales month 1: check does not reference the model (=IF(1,0,#DIV/0!+B3))"]
    );
    let mut with_summary = model();
    with_summary
        .add_worksheet()
        .set_name("Summary")
        .unwrap()
        .write_number(2, 1, 0)
        .unwrap();
    with_summary
        .worksheet_from_name("Model")
        .unwrap()
        .write_formula(2, 1, "=IF(1,0,Summary!B3)")
        .unwrap();
    let passed = report(with_summary);
    assert!(passed.passed, "{passed:?}");
}

#[test]
fn text_cannot_impersonate_a_formula_or_a_reference() {
    let mut book = model();
    let sheet = book.worksheet_from_name("Model").unwrap();
    sheet.write_string(1, 1, "=SUM(drivers)").unwrap();
    sheet.write_formula(2, 1, r#"=IF("B2"="B2",0,0)"#).unwrap();
    let checked = report(book);
    assert_eq!(
        checked.failures,
        [
            "Model revenue month 1: value is not a formula ('=SUM(drivers)')",
            "Model check_sales month 1: check does not reference the model (=IF(\"B2\"=\"B2\",0,0))",
        ]
    );
}
