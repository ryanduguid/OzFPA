use std::{borrow::Cow, io::Write as _};

use calamine::{Data, ExcelDateTime, ExcelDateTimeType};
use zip::{ZipWriter, write::SimpleFileOptions};

use super::{
    cells::{Cell, Kind, Source, TemporalKind, excel_cell, excel_label, infer},
    profile_table,
};

#[test]
fn table_cells_covers_excel_variants_and_durations() {
    assert!(matches!(excel_cell(&Data::Int(42)), Cell::Integer(42)));
    assert_eq!(excel_label(&Data::Int(42)), "42");
    assert_eq!(excel_label(&Data::Empty), "");
    assert_eq!(excel_label(&Data::Float(f64::NAN)), "nan");
    assert_eq!(excel_label(&Data::Bool(true)), "True");

    assert_eq!(
        excel_cell(&Data::DateTimeIso("2026-07-01T12:30:00".into())).header(),
        "2026-07-01 12:30:00"
    );
    assert_eq!(
        excel_cell(&Data::DateTimeIso("12:30:00".into())).header(),
        "12:30:00"
    );
    assert_eq!(
        excel_cell(&Data::DateTimeIso("2026-07-01".into())).header(),
        "2026-07-01"
    );
    assert_eq!(
        excel_cell(&Data::DurationIso("PT1H".into())).header(),
        "PT1H"
    );

    // Zero-day duration (no fractional seconds) and multi-day duration (with ms)
    let zero_days = ExcelDateTime::new(0.25, ExcelDateTimeType::TimeDelta, false);
    assert_eq!(excel_cell(&Data::DateTime(zero_days)).header(), "6:00:00");
    let multi_days = ExcelDateTime::new(2.0 + 0.5 / 86_400.0, ExcelDateTimeType::TimeDelta, false);
    assert!(
        excel_cell(&Data::DateTime(multi_days))
            .header()
            .starts_with("2 days, 0:00:00.")
    );
    let cell = |serial, kind, is_1904| {
        let value = Data::DateTime(ExcelDateTime::new(serial, kind, is_1904));
        let cell = excel_cell(&value);
        assert!(!cell.missing(), "{serial}");
        (matches!(cell, Cell::Temporal(..)), cell.header())
    };
    for (serial, is_1904, expected) in [
        (0.25 + 0.25 / 86_400.0, false, "06:00:00.250000"),
        (3.0, false, "1900-01-03 00:00:00"),
        (59.999_999_999_9, false, "1900-03-01 00:00:00"),
        (60.0, false, "1900-02-28 00:00:00"),
        (61.0, false, "1900-03-01 00:00:00"),
        (46_173.871_778_721_06, false, "2026-05-31 20:55:21.682000"),
        (2_958_465.0, false, "9999-12-31 00:00:00"),
        (1.5, true, "1904-01-02 12:00:00"),
        (2_957_003.0, true, "9999-12-31 00:00:00"),
        (-1.0, false, "1899-12-30 00:00:00"),
        (-2.0, false, "1899-12-29 00:00:00"),
        (-700_000.0, false, "-0017-06-19 00:00:00"),
        (f64::NAN, false, "1899-12-30 00:00:00"),
    ] {
        assert_eq!(
            cell(serial, ExcelDateTimeType::DateTime, is_1904),
            (true, expected.to_owned()),
            "{serial}"
        );
    }
    for (serial, expected) in [
        (f64::NAN, "0:00:00"),
        (1e20, "106751991167 days, 7:12:55.807000"),
    ] {
        assert_eq!(
            cell(serial, ExcelDateTimeType::TimeDelta, false),
            (true, expected.to_owned())
        );
    }
    // No date can hold these, so they keep the number in the file.
    for (serial, is_1904, expected) in [
        (2_958_466.0, false, "2958466"),
        (2_957_004.0, true, "2957004"),
        (2_957_004.5, true, "2957004.5"),
        (-5_000_000.0, false, "-5000000"),
    ] {
        assert_eq!(
            cell(serial, ExcelDateTimeType::DateTime, is_1904),
            (false, expected.to_owned())
        );
    }
}

#[test]
fn table_cells_covers_keys_and_type_inference() {
    assert!(Cell::Empty.raw_key() == Cell::Float(f64::NAN).raw_key());
    assert!(Cell::Integer(7).raw_key() == Cell::Float(7.0).raw_key());

    // Integer, Bool, Float (non-integer), Text (large integer > i128::MAX and < i128::MIN)
    let cells_int = [Cell::Integer(7), Cell::Float(1.5)];
    assert!(matches!(
        infer(&cells_int, false, Source::Excel),
        Kind::Float
    ));
    assert!(Cell::Integer(7).key(Kind::Integer) == Cell::Integer(7).raw_key());
    assert!(Cell::Integer(7).key(Kind::Float) == Cell::Float(7.0).raw_key());

    let cells_bool_float = [Cell::Bool(true), Cell::Float(1.5)];
    assert!(matches!(
        infer(&cells_bool_float, false, Source::Excel),
        Kind::Float
    ));
    assert!(Cell::Bool(true).key(Kind::Float) == Cell::Float(1.0).raw_key());

    let huge_pos = "9999999999999999999999999999999999999999";
    let huge_neg = "-9999999999999999999999999999999999999999";
    let large_ints = [
        Cell::Text(Cow::Borrowed(huge_pos)),
        Cell::Text(Cow::Borrowed(huge_neg)),
    ];
    assert!(matches!(
        infer(&large_ints, false, Source::Delimited),
        Kind::Integer
    ));

    let large_then_text = [
        Cell::Text(Cow::Borrowed(huge_pos)),
        Cell::Text(Cow::Borrowed("abc")),
    ];
    assert!(matches!(
        infer(&large_then_text, false, Source::Delimited),
        Kind::Verbatim
    ));
    assert_eq!(
        Cell::Temporal(TemporalKind::Date, "2026-07-01".into()).header(),
        "2026-07-01"
    );
}

#[test]
fn table_profile_covers_invalid_xls_empty_workbook_and_io_errors() {
    let dir = tempfile::tempdir().unwrap();
    let regular = dir.path().join("plain.csv");
    std::fs::write(&regular, "a,b\n1,2\n").unwrap();
    // Path traversing through a regular file yields a non-NotFound error.
    assert!(profile_table(&regular.join("child.csv")).is_err());

    let fake_xls = dir.path().join("bad.xls");
    std::fs::write(&fake_xls, b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1not-valid-xls").unwrap();
    assert!(profile_table(&fake_xls).is_err());

    let no_sheets = dir.path().join("no_sheets.xlsx");
    write_minimal_xlsx(&no_sheets, false, false);
    assert!(
        profile_table(&no_sheets)
            .unwrap_err()
            .contains("workbook has no worksheets")
    );

    let bad_sheet = dir.path().join("bad_sheet.xlsx");
    write_minimal_xlsx(&bad_sheet, true, true);
    assert!(profile_table(&bad_sheet).is_err());
}

const XLSX_CONTENT_TYPES: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
</Types>"#;

const XLSX_ROOT_RELS: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

fn write_zip_entry(zip: &mut ZipWriter<std::fs::File>, name: &str, body: &[u8]) {
    zip.start_file(name, SimpleFileOptions::default()).unwrap();
    zip.write_all(body).unwrap();
}

fn write_minimal_xlsx(path: &std::path::Path, include_sheet: bool, corrupt_sheet: bool) {
    let mut zip = ZipWriter::new(std::fs::File::create(path).unwrap());
    write_zip_entry(&mut zip, "[Content_Types].xml", XLSX_CONTENT_TYPES);
    write_zip_entry(&mut zip, "_rels/.rels", XLSX_ROOT_RELS);
    let sheets = if include_sheet {
        r#"<sheet name="S1" sheetId="1" r:id="rId1"/>"#
    } else {
        ""
    };
    let wb = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{sheets}</sheets></workbook>"#
    );
    write_zip_entry(&mut zip, "xl/workbook.xml", wb.as_bytes());
    let rel = if include_sheet {
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>"#
    } else {
        ""
    };
    let rels = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rel}</Relationships>"#
    );
    write_zip_entry(&mut zip, "xl/_rels/workbook.xml.rels", rels.as_bytes());
    if include_sheet {
        let body: &[u8] = if corrupt_sheet {
            b"<worksheet><sheetData><row><unclosed"
        } else {
            b"<worksheet/>"
        };
        write_zip_entry(&mut zip, "xl/worksheets/sheet1.xml", body);
    }
    zip.finish().unwrap();
}
