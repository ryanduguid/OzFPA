use super::*;
use rust_xlsxwriter::Workbook;

#[test]
fn profiles_sparse_leading_rows_and_columns() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sparse.xlsx");
    let mut workbook = Workbook::new();
    workbook
        .add_worksheet()
        .write_string(1_048_575, 16_383, "X")
        .unwrap();
    workbook.save(&path).unwrap();
    let profile = profile_table(&path).unwrap();
    assert_eq!(profile.rows, 1_048_575);
    assert_eq!(profile.duplicate_rows, 1_048_573);
    assert_eq!(profile.columns.len(), 16_384);
    assert_eq!(profile.empty_by_column["Unnamed: 0"], 1_048_575);
    assert_eq!(profile.empty_by_column["Unnamed: 16383"], 1_048_574);
}

fn profile(book: &mut Workbook) -> TableProfile {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("profile.xlsx");
    book.save(&path).unwrap();
    profile_table(&path).unwrap()
}

#[test]
fn implicit_and_explicit_blanks_agree_in_unsigned_columns() {
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    for row in [3, 5] {
        sheet.write_string(row, 0, "9223372036854775808").unwrap();
        sheet.write_string(row, 1, "18446744073709551616").unwrap();
    }
    let report = profile(&mut book);
    assert_eq!(report.rows, 5);
    assert_eq!(report.duplicate_rows, 3);
    assert_eq!(report.empty_by_column["Unnamed: 0"], 0);
    assert_eq!(report.empty_by_column["Unnamed: 1"], 3);
}

#[test]
fn spreadsheet_errors_remain_missing_before_and_after_unique_keys() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("errors.xlsx");
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    for row in 1..=3 {
        sheet.write_number(row, 1, row).unwrap();
        for column in [0, 2] {
            sheet
                .write_string(row, column, "9223372036854775808")
                .unwrap();
        }
    }
    crate::workbook_tests::edit_part(book, &path, "xl/worksheets/sheet1.xml", |xml| {
        let errors = xml
            .replace(r#"r="A3" t="s"><v>0</v>"#, r#"r="A3" t="e"><v>#N/A</v>"#)
            .replace(r#"r="C3" t="s"><v>0</v>"#, r#"r="C3" t="e"><v>#REF!</v>"#);
        assert!(errors.contains("#N/A") && errors.contains("#REF!"));
        Some(errors)
    });
    let report = profile_table(&path).unwrap();
    assert_eq!(report.rows, 3);
    assert_eq!(report.duplicate_rows, 0);
    assert_eq!(report.empty_by_column["Unnamed: 0"], 1);
    assert_eq!(report.empty_by_column["Unnamed: 2"], 1);
}

#[test]
fn excel_flags_preserve_native_and_text_distinctions() {
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    sheet.write_string(0, 0, "flag").unwrap();
    sheet.write_boolean(1, 0, true).unwrap();
    sheet.write_string(2, 0, "TRUE").unwrap();
    sheet.write_boolean(3, 0, true).unwrap();
    sheet.write_string(4, 0, "true").unwrap();
    assert_eq!(profile(&mut book).duplicate_rows, 1);
    let mut text = Workbook::new();
    let sheet = text.add_worksheet();
    sheet.write_string(0, 0, "flag").unwrap();
    sheet.write_string(1, 0, "TRUE").unwrap();
    sheet.write_boolean(2, 0, true).unwrap();
    sheet.write_string(3, 0, "true").unwrap();
    assert_eq!(profile(&mut text).duplicate_rows, 2);
}

#[test]
fn spreadsheet_numbers_include_native_booleans_and_out_of_range_text() {
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    sheet.write_string(0, 0, "code").unwrap();
    sheet.write_string(0, 1, "value").unwrap();
    sheet.write_boolean(1, 0, true).unwrap();
    sheet.write_number(2, 0, 1).unwrap();
    sheet.write_string(3, 0, "01").unwrap();
    sheet.write_string(4, 0, "+1").unwrap();
    for (row, label) in [
        (1, "18446744073709551616"),
        (2, "018446744073709551616"),
        (3, "1.0"),
        (4, "None"),
    ] {
        sheet.write_string(row, 1, label).unwrap();
    }
    let report = profile(&mut book);
    assert_eq!(report.duplicate_rows, 1);
    assert_eq!(report.empty_by_column["value"], 1);
}

#[test]
fn delimited_records_keep_index_fields_and_first_error_in_source_order() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("data.csv");
    for (data, expected) in [
        (
            "X,Y\n1,2\n3,4,5\n\"unfinished",
            "Expected 2 fields in line 3, saw 3",
        ),
        (
            "X,Y\n1,2\n3,4,\"unfinished",
            "EOF inside string starting at row 2",
        ),
    ] {
        fs::write(&path, data).unwrap();
        assert!(profile_table(&path).unwrap_err().contains(expected));
        assert_eq!(fs::read_to_string(&path).unwrap(), data);
    }
    fs::write(
        &path,
        "n,city\n1,-9223372036854775809,Perth\n2,-9223372036854775808,Perth\n3,1.0\n",
    )
    .unwrap();
    let result = profile_table(&path).unwrap();
    assert_eq!(result.rows, 3);
    assert_eq!(result.empty_by_column["city"], 1);
    assert_eq!(result.duplicate_rows, 1);
}

#[test]
fn duplicate_groups_refine_until_the_last_column() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("data.tsv");
    fs::write(&path,"\u{feff}a\tb\tc\r\n1\tA\t2\r\n1\tA\t3\r\n01\tA\t02\r\n1\tB\t3\r\n2\tA\t2\r\n1\tA\t\r\n1\tA\tNA\r\n").unwrap();
    let result = profile_table(&path).unwrap();
    assert_eq!(result.duplicate_rows, 2);
    assert_eq!(result.empty_by_column["c"], 2);
}

#[test]
fn dates_outside_the_excel_calendar_are_neither_blank_nor_duplicates() {
    let date = rust_xlsxwriter::Format::new().set_num_format("yyyy-mm-dd");
    for serials in [[-1.0, -2.0, 3.0], [2_958_466.0, 2_958_467.0, 45_000.0]] {
        let mut book = Workbook::new();
        let sheet = book.add_worksheet();
        sheet.write_string(0, 0, "Date").unwrap();
        for (row, serial) in (1..).zip(serials) {
            sheet
                .write_number_with_format(row, 0, serial, &date)
                .unwrap();
        }
        let profile = profile(&mut book);
        assert_eq!(profile.empty_by_column["Date"], 0, "{serials:?}");
        assert_eq!(profile.duplicate_rows, 0, "{serials:?}");
    }
}
