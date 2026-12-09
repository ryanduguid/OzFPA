//! Counts and column names from a local delimited file or the first worksheet.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::{BufRead, BufReader},
    path::Path,
};

use calamine::{Data, Reader, SheetType, Sheets, Xls, Xlsx};
use caseless::default_case_fold_str;
use chrono::Timelike;
use serde::Serialize;

use crate::{python_text::float_text, xero_csv::table_rows};

const MISSING_TEXT: &[&str] = &[
    "", "#N/A", "#N/A N/A", "#NA", "-1.#IND", "-1.#QNAN", "-NaN", "-nan", "1.#IND", "1.#QNAN",
    "<NA>", "N/A", "NA", "NULL", "NaN", "None", "n/a", "nan", "null",
];

/// Profile of the first table in a file, with the data left untouched.
#[derive(Debug, Serialize)]
pub struct TableProfile {
    pub rows: usize,
    pub columns: Vec<String>,
    pub empty_by_column: BTreeMap<String, usize>,
    pub duplicate_rows: usize,
}

/// Read CSV, TSV, XLS, XLSM or XLSX and profile its first table.
///
/// # Errors
///
/// Returns a message for a missing, unreadable, unsupported or malformed file.
pub fn profile_table(path: &Path) -> Result<TableProfile, String> {
    match fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("source file not found: {}", path.display()));
        }
        Err(error) => return Err(error.to_string()),
        Ok(metadata) if !metadata.is_file() => return Err("source path is not a file".into()),
        Ok(_) => {}
    }
    let extension = path
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_default();
    let table = match default_case_fold_str(extension).as_str() {
        "csv" => delimited(path, ',')?,
        "tsv" => delimited(path, '\t')?,
        "xls" | "xlsm" | "xlsx" => workbook(path)?,
        _ => return Err("source-profile supports CSV, TSV, XLS, XLSM, and XLSX".into()),
    };
    Ok(summarize(table))
}

#[derive(Debug)]
enum Cell {
    Empty,
    Text(String),
    Integer(i64),
    Float(f64),
    Bool(bool),
    Temporal(TemporalKind, String),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum TemporalKind {
    Date,
    DateTime,
    Time,
    Duration,
}

#[derive(Default)]
struct Table {
    header: Vec<Cell>,
    rows: Vec<Vec<Cell>>,
    empty_rows: usize,
    empty_columns: usize,
}

fn delimited(path: &Path, delimiter: char) -> Result<Table, String> {
    let text = fs::read_to_string(path).map_err(|error| error.to_string())?;
    let mut records = table_rows(&text, delimiter)?.into_iter();
    let Some(header) = records.next() else {
        return Err("No columns to parse from file".into());
    };
    let width = header.cells.len();
    let mut records = records.peekable();
    // An overwide first record supplies implicit index fields, not data columns.
    let line_width = records
        .peek()
        .map_or(width, |row| width.max(row.cells.len()));
    let index_width = line_width - width;
    let mut rows = Vec::with_capacity(records.size_hint().0);
    for row in records {
        if row.cells.len() > line_width {
            return Err(format!(
                "Error tokenizing data. C error: Expected {line_width} fields in line {}, saw {}\n",
                row.line,
                row.cells.len(),
            ));
        }
        let mut values: Vec<_> = row
            .cells
            .into_iter()
            .skip(index_width)
            .map(Cell::Text)
            .collect();
        values.resize_with(width, || Cell::Empty);
        rows.push(values);
    }
    Ok(Table {
        header: header.cells.into_iter().map(Cell::Text).collect(),
        rows,
        ..Table::default()
    })
}

fn workbook(path: &Path) -> Result<Table, String> {
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut source = BufReader::new(file);
    let signature = source.fill_buf().map_err(|error| error.to_string())?;
    let mut book = if signature.starts_with(b"PK\x03\x04") {
        Sheets::Xlsx(Xlsx::new(source).map_err(|error| error.to_string())?)
    } else if signature.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1")
        || signature.starts_with(b"\x09\x00\x04\x00\x07\x00\x10\x00")
        || signature.starts_with(b"\x09\x02\x06\x00\x00\x00\x10\x00")
        || signature.starts_with(b"\x09\x04\x06\x00\x00\x00\x10\x00")
    {
        Sheets::Xls(Xls::new(source).map_err(|error| error.to_string())?)
    } else {
        return Err(
            "Excel file format cannot be determined, you must specify an engine manually.".into(),
        );
    };
    let name = book
        .sheets_metadata()
        .iter()
        .find(|sheet| sheet.typ == SheetType::WorkSheet)
        .ok_or_else(|| "workbook has no worksheets".to_owned())?
        .name
        .clone();
    let sheet = book
        .worksheet_range(&name)
        .map_err(|error| error.to_string())?;
    let Some((top, left)) = sheet.start() else {
        return Ok(Table::default());
    };
    let mut rows = sheet
        .rows()
        .map(|row| row.iter().map(excel_cell).collect::<Vec<_>>());
    let mut header = Vec::new();
    header.resize_with(left as usize, || Cell::Empty);
    if top == 0 {
        header.extend(rows.next().unwrap_or_default());
    } else {
        header.resize_with(left as usize + sheet.width(), || Cell::Empty);
    }
    Ok(Table {
        header,
        rows: rows.collect(),
        empty_rows: top.saturating_sub(1) as usize,
        empty_columns: left as usize,
    })
}

pub(crate) fn excel_label(data: &Data) -> String {
    match data {
        Data::Error(error) => error.to_string(),
        _ => excel_cell(data).header(),
    }
}

fn excel_cell(data: &Data) -> Cell {
    match data {
        Data::Empty | Data::Error(_) => Cell::Empty,
        Data::String(text) => Cell::Text(text.clone()),
        Data::Int(value) => Cell::Integer(*value),
        Data::Float(value) => Cell::Float(*value),
        Data::Bool(value) => Cell::Bool(*value),
        Data::DateTime(value) if value.is_duration() => {
            value.as_duration().map_or(Cell::Empty, |duration| {
                Cell::Temporal(TemporalKind::Duration, duration_label(duration))
            })
        }
        Data::DateTime(value) => value.as_datetime().map_or(Cell::Empty, |date| {
            let (kind, mut text) = if (0.0..1.0).contains(&value.as_f64()) {
                (TemporalKind::Time, date.format("%H:%M:%S").to_string())
            } else {
                (
                    TemporalKind::DateTime,
                    date.format("%Y-%m-%d %H:%M:%S").to_string(),
                )
            };
            if date.nanosecond() != 0 {
                use std::fmt::Write;
                write!(text, ".{:06}", date.nanosecond() / 1_000).expect("writing to String");
            }
            Cell::Temporal(kind, text)
        }),
        Data::DateTimeIso(text) => {
            if text.contains(['T', ' ']) {
                Cell::Temporal(TemporalKind::DateTime, text.replacen('T', " ", 1))
            } else if text.contains(':') {
                Cell::Temporal(TemporalKind::Time, text.clone())
            } else {
                Cell::Temporal(TemporalKind::Date, text.clone())
            }
        }
        Data::DurationIso(text) => Cell::Temporal(TemporalKind::Duration, text.clone()),
    }
}

fn duration_label(duration: chrono::TimeDelta) -> String {
    use std::fmt::Write;

    let millis = duration.num_milliseconds();
    let days = millis.div_euclid(86_400_000);
    let rest = millis.rem_euclid(86_400_000);
    let mut label = if days == 0 {
        String::new()
    } else {
        let unit = if days == 1 || days == -1 {
            "day"
        } else {
            "days"
        };
        format!("{days} {unit}, ")
    };
    write!(
        label,
        "{}:{:02}:{:02}",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1_000 % 60
    )
    .expect("writing to String");
    if rest % 1_000 != 0 {
        write!(label, ".{:06}", rest % 1_000 * 1_000).expect("writing to String");
    }
    label
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Key<'a> {
    Missing,
    Number(i128),
    LargeInteger(bool, &'a str),
    Float(u64),
    Text(&'a str),
    Temporal(TemporalKind, &'a str),
}

#[derive(Clone, Copy)]
enum Kind {
    Integer,
    Float,
    Bool,
    Object,
    Verbatim,
}

fn number_key(value: f64) -> Key<'static> {
    if value.is_nan() {
        return Key::Missing;
    }
    let integer = value as i128;
    if (i128::MIN as f64..i128::MAX as f64).contains(&value) && integer as f64 == value {
        return Key::Number(integer);
    }
    Key::Float(value.to_bits())
}

fn text_integer(text: &str) -> Option<Key<'_>> {
    let text = text.trim_ascii();
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(text.parse::<i128>().map_or_else(
        |_| Key::LargeInteger(text.starts_with('-'), digits.trim_start_matches('0')),
        Key::Number,
    ))
}

impl Cell {
    fn missing(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::Text(text) => MISSING_TEXT.contains(&text.as_str()),
            Self::Float(value) => value.is_nan(),
            _ => false,
        }
    }

    fn integer(&self) -> Option<Key<'_>> {
        match self {
            Self::Integer(value) => Some(Key::Number(i128::from(*value))),
            Self::Float(value) => match number_key(*value) {
                key @ Key::Number(_) => Some(key),
                _ => None,
            },
            Self::Text(text) => text_integer(text),
            _ => None,
        }
    }

    fn number(&self) -> Option<f64> {
        match self {
            Self::Integer(value) => Some(*value as f64),
            Self::Float(value) => Some(*value),
            Self::Text(text) => text
                .trim_ascii()
                .parse::<f64>()
                .ok()
                .filter(|value| !value.is_nan()),
            _ => None,
        }
    }

    fn boolean(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            Self::Text(text) if text.eq_ignore_ascii_case("true") => Some(true),
            Self::Text(text) if text.eq_ignore_ascii_case("false") => Some(false),
            _ => None,
        }
    }

    fn raw_key(&self) -> Key<'_> {
        match self {
            Self::Empty => Key::Missing,
            Self::Text(text) => Key::Text(text),
            Self::Temporal(kind, text) => Key::Temporal(*kind, text),
            Self::Integer(value) => Key::Number(i128::from(*value)),
            Self::Float(value) => number_key(*value),
            Self::Bool(value) => Key::Number(i128::from(*value)),
        }
    }

    fn key(&self, kind: Kind) -> Key<'_> {
        if matches!(kind, Kind::Verbatim) {
            return self.raw_key();
        }
        if self.missing() {
            return Key::Missing;
        }
        match kind {
            Kind::Integer => self.integer().unwrap_or_else(|| self.raw_key()),
            Kind::Float => number_key(self.number().expect("inferred numeric column")),
            Kind::Bool => Key::Number(i128::from(self.boolean().expect("inferred boolean column"))),
            Kind::Object | Kind::Verbatim => self.raw_key(),
        }
    }

    fn header(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Text(text) | Self::Temporal(_, text) => text.clone(),
            Self::Integer(value) => value.to_string(),
            Self::Float(value) => match number_key(*value) {
                Key::Number(int) => int.to_string(),
                _ if value.is_infinite() => value.to_string(),
                _ => float_text(*value),
            },
            Self::Bool(true) => "True".into(),
            Self::Bool(false) => "False".into(),
        }
    }
}

fn infer<'a>(cells: impl Iterator<Item = &'a Cell>, mut has_missing: bool) -> Kind {
    let mut unsigned = false;
    let mut large = false;
    let mut negative = false;
    let mut integer = true;
    let mut number = true;
    let mut boolean = true;
    for cell in cells {
        if cell.missing() {
            has_missing = true;
            continue;
        }
        if integer {
            match cell.integer() {
                Some(Key::Number(value)) if value > i128::from(i64::MAX) => {
                    if value <= i128::from(u64::MAX) {
                        unsigned = true;
                    } else {
                        large = true;
                    }
                }
                Some(Key::Number(value)) if value < i128::from(i64::MIN) => large = true,
                Some(Key::Number(value)) if value < 0 => negative = true,
                Some(Key::LargeInteger(..)) => large = true,
                Some(_) => {}
                None => integer = false,
            }
        }
        number = number && cell.number().is_some();
        boolean = boolean && cell.boolean().is_some();
    }
    match () {
        () if integer && large => Kind::Integer,
        () if integer && unsigned && (negative || has_missing) => Kind::Verbatim,
        () if integer && !has_missing => Kind::Integer,
        () if large => Kind::Verbatim,
        () if number => Kind::Float,
        () if boolean => Kind::Bool,
        _ => Kind::Object,
    }
}

fn columns(header: Vec<Cell>) -> Vec<String> {
    let mut blank = Vec::new();
    let header: Vec<_> = header
        .into_iter()
        .enumerate()
        .map(|(index, cell)| {
            if matches!(&cell, Cell::Empty) || matches!(&cell, Cell::Text(text) if text.is_empty())
            {
                blank.push(index);
                Cell::Text(format!("Unnamed: {index}"))
            } else {
                cell
            }
        })
        .collect();
    let original: HashSet<_> = header.iter().map(Cell::raw_key).collect();
    let mut generated = HashSet::new();
    let mut counts = HashMap::new();
    let mut names = vec![String::new(); header.len()];
    for index in (0..header.len())
        .filter(|index| blank.binary_search(index).is_err())
        .chain(blank.iter().copied())
    {
        let key = header[index].raw_key();
        let name = header[index].header();
        let count = counts.entry(key).or_insert(0usize);
        if *count == 0 {
            names[index] = name;
            *count = 1;
        } else {
            loop {
                let candidate = format!("{name}.{count}");
                *count += 1;
                if !original.contains(&Key::Text(&candidate)) && generated.insert(candidate.clone())
                {
                    names[index] = candidate;
                    break;
                }
            }
        }
    }
    names
}

fn summarize(table: Table) -> TableProfile {
    let Table {
        header,
        rows,
        empty_rows,
        empty_columns,
    } = table;
    let columns = columns(header);
    let width = columns.len() - empty_columns;
    let count = rows.len() + empty_rows;
    let kinds: Vec<_> = (0..width)
        .map(|index| infer(rows.iter().map(|row| &row[index]), empty_rows > 0))
        .collect();
    let mut empty = vec![count; empty_columns];
    empty.resize(columns.len(), empty_rows);
    let mut seen = HashSet::new();
    if empty_rows > 0 {
        seen.insert(vec![Key::Missing; width]);
    }
    for row in &rows {
        let keys: Vec<_> = row
            .iter()
            .zip(&kinds)
            .zip(&mut empty[empty_columns..])
            .map(|((cell, &kind), count)| {
                let key = cell.key(kind);
                *count += usize::from(key == Key::Missing);
                key
            })
            .collect();
        seen.insert(keys);
    }
    TableProfile {
        rows: count,
        duplicate_rows: count - seen.len(),
        empty_by_column: columns.iter().cloned().zip(empty).collect(),
        columns,
    }
}

#[cfg(test)]
mod tests {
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
}
