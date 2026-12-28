//! Fixtures for workbook records the public writer cannot emit.

use std::{
    fs::File,
    io::{Cursor, Read, Write},
    path::Path,
};

use rust_xlsxwriter::Workbook;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

pub(crate) fn edit_part(
    mut book: Workbook,
    path: &Path,
    part: &str,
    edit: impl Fn(&str) -> Option<String>,
) {
    let mut input = ZipArchive::new(Cursor::new(book.save_to_buffer().unwrap())).unwrap();
    let mut output = ZipWriter::new(File::create(path).unwrap());
    let selected = input.index_for_name(part).unwrap();
    for index in 0..input.len() {
        let mut file = input.by_index(index).unwrap();
        if index != selected {
            output.raw_copy_file(file).unwrap();
            continue;
        }
        let mut xml = String::new();
        file.read_to_string(&mut xml).unwrap();
        if let Some(updated) = edit(&xml) {
            output
                .start_file(part, SimpleFileOptions::default())
                .unwrap();
            output.write_all(updated.as_bytes()).unwrap();
        }
    }
    output.finish().unwrap();
}

#[test]
fn cash13_forecast_sheet_writes_recalculating_formulas_and_cached_values() {
    use calamine::{Data, Reader, Xlsx, open_workbook};

    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain.xlsx");
    crate::cash13_to_excel(
        "opening_cash: -0.0\nweeks: 2\nfacility_limit: 500\nreceipts: [{name: S, amount: 100, start_week: 1}]\n",
        None,
        &plain,
    )
    .unwrap();
    let mut book: Xlsx<_> = open_workbook(&plain).unwrap();
    let formulas = book.worksheet_formula("Forecast").unwrap();
    assert_eq!(
        formulas.get_value((1, 3)).map(String::as_str),
        Some("B2-C2")
    );
    assert_eq!(formulas.get_value((1, 4)).map(String::as_str), Some("0+D2"));
    assert_eq!(
        formulas.get_value((2, 4)).map(String::as_str),
        Some("E2+D3")
    );
    assert_eq!(
        formulas.get_value((1, 5)).map(String::as_str),
        Some("E2+500")
    );
    let values = book.worksheet_range("Forecast").unwrap();
    assert_eq!(values.get_value((1, 4)), Some(&Data::Float(100.0)));
    assert_eq!(values.get_value((1, 5)), Some(&Data::Float(600.0)));

    let debt_interest = dir.path().join("debt_interest.xlsx");
    crate::cash13_to_excel(
        "opening_cash: 100\nweeks: 2\nfacility_limit: 500\nopening_drawn: 200\nfacility_rate: 0.052\n",
        None,
        &debt_interest,
    )
    .unwrap();
    let mut book2: Xlsx<_> = open_workbook(&debt_interest).unwrap();
    let f2 = book2.worksheet_formula("Forecast").unwrap();
    assert_eq!(
        f2.get_value((1, 5)).map(String::as_str),
        Some("200*0.052/52")
    );
    assert_eq!(
        f2.get_value((2, 5)).map(String::as_str),
        Some("I2*0.052/52")
    );
    assert_eq!(
        f2.get_value((1, 6)).map(String::as_str),
        Some("(B2-C2-F2)+(D2-E2)")
    );
    assert_eq!(f2.get_value((1, 7)).map(String::as_str), Some("100+G2"));
    assert_eq!(f2.get_value((2, 7)).map(String::as_str), Some("H2+G3"));
    assert_eq!(f2.get_value((1, 8)).map(String::as_str), Some("200+D2-E2"));
    assert_eq!(f2.get_value((2, 8)).map(String::as_str), Some("I2+D3-E3"));
    assert_eq!(f2.get_value((1, 9)).map(String::as_str), Some("500-I2"));
    assert_eq!(f2.get_value((1, 10)).map(String::as_str), Some("H2+J2"));
    let v2 = book2.worksheet_range("Forecast").unwrap();
    assert_eq!(v2.get_value((1, 5)), Some(&Data::Float(0.2)));
    assert_eq!(v2.get_value((1, 10)), Some(&Data::Float(399.8)));

    let debt_no_rate = dir.path().join("debt_no_rate.xlsx");
    crate::cash13_to_excel(
        "opening_cash: -10\nweeks: 2\nfacility_limit: 200\nopening_drawn: 50\n",
        None,
        &debt_no_rate,
    )
    .unwrap();
    let mut book3: Xlsx<_> = open_workbook(&debt_no_rate).unwrap();
    let f3 = book3.worksheet_formula("Forecast").unwrap();
    assert_eq!(
        f3.get_value((1, 5)).map(String::as_str),
        Some("(B2-C2)+(D2-E2)")
    );
    assert_eq!(f3.get_value((1, 6)).map(String::as_str), Some("-10+F2"));
    assert_eq!(f3.get_value((2, 6)).map(String::as_str), Some("G2+F3"));
    assert_eq!(f3.get_value((1, 7)).map(String::as_str), Some("50+D2-E2"));
    assert_eq!(f3.get_value((2, 7)).map(String::as_str), Some("H2+D3-E3"));
    assert_eq!(f3.get_value((1, 8)).map(String::as_str), Some("200-H2"));
    assert_eq!(f3.get_value((1, 9)).map(String::as_str), Some("G2+I2"));
    let v3 = book3.worksheet_range("Forecast").unwrap();
    assert_eq!(v3.get_value((1, 9)), Some(&Data::Float(140.0)));
}
