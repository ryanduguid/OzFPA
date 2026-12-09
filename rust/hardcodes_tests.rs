use super::*;
use rust_xlsxwriter::Workbook;

// Excel stores shared formulas and cached values separately. The model writer
// emits individual formulas, so supply the worksheet XML for these cases.
fn saved_sheet(path: &Path, xml: Option<&str>) {
    use std::io::{Cursor, Write};
    use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

    let mut book = Workbook::new();
    book.add_worksheet().set_name("Model").unwrap();
    let mut input = ZipArchive::new(Cursor::new(book.save_to_buffer().unwrap())).unwrap();
    let mut output = ZipWriter::new(std::fs::File::create(path).unwrap());
    for index in 0..input.len() {
        let file = input.by_index(index).unwrap();
        const SHEET: &str = "xl/worksheets/sheet1.xml";
        if file.name().unwrap() != SHEET {
            output.raw_copy_file(file).unwrap();
        } else if let Some(xml) = xml {
            output
                .start_file(SHEET, SimpleFileOptions::default())
                .unwrap();
            output.write_all(xml.as_bytes()).unwrap();
        }
    }
    output.finish().unwrap();
}

#[test]
fn shared_formulas_use_the_expression_once_per_cell_even_with_cached_numbers() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("model.xlsx");
    saved_sheet(
        &path,
        Some(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
        <row r="1"><c r="B1"><v>1</v></c><c r="C1"><v>2</v></c><c r="D1"/><c r="E1" t="str"><v>Later</v></c></row>
        <row r="2"><c r="A2"><f>A9</f><v>8</v></c>
          <c r="B2"><f t="shared" ref="B2:C2" si="0">B9*2</f><v>600</v></c>
          <c r="C2"><f t="shared" si="0"/><v>700</v></c><c r="E2"><v>999</v></c></row>
        <row r="3"><c r="A3" t="e"><v>#N/A</v></c><c r="B3"><v>4</v></c></row>
        </sheetData></worksheet>"#,
        ),
    );
    let report = hardcode_report(&path, "Model", KERNEL_LITERALS).unwrap();
    assert_eq!(report.cells_checked, 3);
    let hits: Vec<_> = report
        .hardcodes
        .iter()
        .map(|h| (h.cell.as_str(), h.line.as_str(), h.value, h.in_formula))
        .collect();
    assert_eq!(
        hits,
        [
            ("B2", "=A9", 2.0, true),
            ("C2", "=A9", 2.0, true),
            ("B3", "#N/A", 4.0, false)
        ]
    );
}

#[test]
fn broken_worksheets_never_return_a_partial_clean_report() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("model.xlsx");
    let check = || hardcode_report(&path, "Model", KERNEL_LITERALS);
    saved_sheet(&path, None);
    assert!(check().is_err());
    saved_sheet(&path, Some("<worksheet/>"));
    assert!(check().is_err());
    for (cell, reason) in [
        (r#"<c r="A2"><v>2</v></c>"#, "unordered cell"),
        (r#"<c r="B2"><v>1e999</v></c>"#, "B2 is not a finite number"),
        (r#"<c r="B2"><f>A2*1e999</f></c>"#, "B2: formula literal"),
        (r#"<c r="B2" t="n"><v>invalid</v></c>"#, ""),
    ] {
        let rows = format!(
            r#"<row r="1"><c r="B1"><v>1</v></c></row><row r="2"><c r="A2"><v>1</v></c>{cell}</row>"#
        );
        saved_sheet(
            &path,
            Some(&format!(
                "<worksheet><sheetData>{rows}</sheetData></worksheet>"
            )),
        );
        let error = check().unwrap_err();
        assert!(!error.is_empty() && error.contains(reason), "{error}");
    }
}

#[test]
fn literal_order_signs_and_percentages_follow_excel_model_conventions() {
    for (formula, expected) in [
        ("=B2*1.1", vec![1.1]),
        ("=rev_annual_ch1*(1+growth_ch1)^2", vec![1.0]),
        ("=B2^1.5+B2^-2+B2^+3E1", vec![1.5, 30.0]),
        ("='FY 2026''s'!B3+Sheet2!C4+2", vec![2.0]),
        (r#"=IF(B2>0,"Q3 ""2026""",3)"#, vec![0.0, 3.0]),
        ("=$B$12+AB12+A$2+$B2+.5", vec![0.5]),
        ("=4E-15*MAX(B2,-B2)", vec![4e-15]),
        ("=LOG10(B2)+sum_1+name.45", vec![]),
        ("=IFERROR(A1,#DIV/0!)+5", vec![5.0]),
        ("=-5+B2*-5+B2-5+B2--5", vec![-5.0, -5.0, 5.0, -5.0]),
        ("=B2*5%+B2*-5 %", vec![0.05, -0.05]),
        ("=--5+(-2)- - - 3", vec![5.0, -2.0, 3.0]),
        ("=SUM(1:10)+SUM($2 : $20)+SUM(Sheet2!3:4)", vec![]),
        ("=SUM(A1:A3,3,3,４)", vec![3.0, 3.0, 4.0]),
        ("=SUM(Table1[[#Data],[2026]])+[2]Sheet1!A1+5", vec![5.0]),
        ("=売上2026+日本2026!A1+5", vec![5.0]),
        (r#"='FY "2026'!A1+5+IF(A2="x",3,4)"#, vec![5.0, 3.0, 4.0]),
        ("=SUM({-5;-6})+A1^5%", vec![-5.0, -6.0, 0.05]),
    ] {
        assert_eq!(formula_literals(formula).unwrap(), expected, "{formula}");
    }
    assert!(formula_literals("=1e999").is_err());
}

#[test]
fn read_only_check_respects_sparse_rows_header_gaps_and_cached_formulas() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("model.xlsx");
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    sheet.set_name("Plan").unwrap();
    sheet
        .write_row(0, 0, ["Line", "Jul", "Aug", "Sep"])
        .unwrap();
    sheet.write_string(0, 5, "After gap").unwrap();
    sheet.write_string(1, 0, " Revenue ").unwrap();
    sheet.write_number(1, 1, 1).unwrap();
    sheet.write_formula(1, 2, "=B2*1.1+500+500-12").unwrap();
    sheet.write_boolean(1, 3, true).unwrap();
    sheet.write_number(1, 5, 99).unwrap();
    sheet.write_number(2, 1, 88).unwrap();
    sheet.write_string(3, 0, "  ").unwrap();
    sheet.write_number(3, 1, 77).unwrap();
    sheet.write_string(4, 0, "Costs").unwrap();
    sheet.write_string(4, 1, "n/a").unwrap();
    sheet.write_formula(4, 2, "=-1*B2+4E-15+30").unwrap();
    sheet.write_number(1_048_575, 16_383, 11).unwrap();
    book.save(&path).unwrap();

    let before = std::fs::read(&path).unwrap();
    let report = hardcode_report(&path, "Plan", KERNEL_LITERALS).unwrap();
    assert!(!report.passed);
    assert_eq!(report.cells_checked, 4);
    assert_eq!(report.hardcodes.len(), 4);
    assert!(report.hardcodes.iter().all(|h| h.line == " Revenue "));
    let hits: Vec<_> = report
        .hardcodes
        .iter()
        .map(|h| (h.cell.as_str(), h.value, h.in_formula))
        .collect();
    assert_eq!(
        hits,
        [
            ("B2", 1.0, false),
            ("C2", 1.1, true),
            ("C2", 500.0, true),
            ("C2", 500.0, true)
        ]
    );
    assert_eq!(
        hardcode_report(&path, "Model", &[]).unwrap_err(),
        "Model sheet is missing"
    );
    assert!(hardcode_report(&path, "Plan", &[f64::INFINITY]).is_err());
    assert_eq!(std::fs::read(path).unwrap(), before);
}
