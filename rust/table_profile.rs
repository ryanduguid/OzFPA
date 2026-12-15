//! Counts and column names from a local delimited file or the first worksheet.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::{BufRead, BufReader},
    path::Path,
};

use calamine::{Data, Range, Reader, SheetType, Sheets, Xls, Xlsx};
use caseless::default_case_fold_str;
use serde::Serialize;

use crate::xero_csv::table_rows;

#[path = "table_cells.rs"]
mod cells;
pub(crate) use cells::excel_label;
use cells::{Cell, Key, Source, excel_cell, infer};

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
    match default_case_fold_str(extension).as_str() {
        "csv" => delimited(path, ','),
        "tsv" => delimited(path, '\t'),
        "xls" | "xlsm" | "xlsx" => workbook(path),
        _ => Err("source-profile supports CSV, TSV, XLS, XLSM, and XLSX".into()),
    }
}

fn delimited(path: &Path, delimiter: char) -> Result<TableProfile, String> {
    let text = fs::read_to_string(path).map_err(|error| error.to_string())?;
    let mut records = table_rows(&text, delimiter);
    let Some(header) = records.next().transpose()? else {
        return Err("No columns to parse from file".into());
    };
    let width = header.cells.len();
    let mut columns: Vec<Vec<_>> = (0..width).map(|_| Vec::new()).collect();
    let mut count = 0;
    let mut line_width = width;
    for row in records {
        let row = row?;
        // Extra fields in the first record form the implicit index.
        if count == 0 {
            line_width = line_width.max(row.cells.len());
        } else if row.cells.len() > line_width {
            return Err(format!(
                "Error tokenizing data. C error: Expected {line_width} fields in line {}, saw {}\n",
                row.line,
                row.cells.len()
            ));
        }
        let mut values = row.cells.into_iter().skip(line_width - width);
        for column in &mut columns {
            column.push(values.next().map_or(Cell::Empty, Cell::Text));
        }
        count += 1;
    }
    let header = header.cells.into_iter().map(Cell::Text).collect();
    Ok(summarize(
        header,
        columns.into_iter(),
        count,
        0,
        Source::Delimited,
    ))
}

fn first_worksheet(path: &Path) -> Result<Range<Data>, String> {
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
    book.worksheet_range(&name)
        .map_err(|error| error.to_string())
}

fn workbook(path: &Path) -> Result<TableProfile, String> {
    let sheet = first_worksheet(path)?;
    let Some((top, left)) = sheet.start() else {
        return Ok(summarize(
            Vec::new(),
            std::iter::empty(),
            0,
            0,
            Source::Excel,
        ));
    };
    let mut header = Vec::new();
    header.resize_with(left as usize, || Cell::Empty);
    let skip = usize::from(top == 0);
    if top == 0 {
        header.extend(
            sheet
                .rows()
                .next()
                .unwrap_or_default()
                .iter()
                .map(excel_cell),
        );
    } else {
        header.resize_with(left as usize + sheet.width(), || Cell::Empty);
    }
    let data = (0..sheet.width()).map(|column| {
        sheet
            .rows()
            .skip(skip)
            .map(|row| excel_cell(&row[column]))
            .collect()
    });
    Ok(summarize(
        header,
        data,
        sheet.height() - skip,
        top.saturating_sub(1) as usize,
        Source::Excel,
    ))
}

fn columns(header: Vec<Cell<'_>>) -> Vec<String> {
    let mut blank = Vec::new();
    let header: Vec<_> = header
        .into_iter()
        .enumerate()
        .map(|(index, cell)| {
            if matches!(&cell, Cell::Empty) || matches!(&cell, Cell::Text(text) if text.is_empty())
            {
                blank.push(index);
                Cell::Text(format!("Unnamed: {index}").into())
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

// After column n, equal group IDs mean the rows match on the first n
// columns. The map stores one column of keys and resolves hash collisions
// by equality. All implicit leading blank rows share a single representative.
fn summarize<'a>(
    header: Vec<Cell<'_>>,
    data: impl ExactSizeIterator<Item = Vec<Cell<'a>>>,
    rows: usize,
    empty_rows: usize,
    source: Source,
) -> TableProfile {
    let columns = columns(header);
    let count = rows + empty_rows;
    let mut empty = vec![count; columns.len() - data.len()];
    let leading = empty_rows != 0;
    let mut ids = vec![0; rows + usize::from(leading)];
    let mut unique = usize::from(!ids.is_empty());
    for cells in data {
        let separate = unique == ids.len();
        if separate && !leading && !cells.iter().any(Cell::missing) {
            empty.push(0);
            continue;
        }
        let kind = infer(&cells, leading, source);
        let blank = Cell::Empty.key(kind);
        let mut missing = empty_rows.saturating_sub(1) * usize::from(blank == Key::Missing);
        let mut groups = HashMap::new();
        let keys = cells
            .iter()
            .map(|cell| cell.key(kind))
            .chain(leading.then_some(blank));
        for (id, key) in ids.iter_mut().zip(keys) {
            missing += usize::from(key == Key::Missing);
            if !separate {
                let next = groups.len();
                *id = *groups.entry((*id, key)).or_insert(next);
            }
        }
        if !separate {
            unique = groups.len();
        }
        empty.push(missing);
    }
    TableProfile {
        rows: count,
        duplicate_rows: count - unique,
        empty_by_column: columns.iter().cloned().zip(empty).collect(),
        columns,
    }
}

#[cfg(test)]
#[path = "coverage_table_tests.rs"]
mod coverage_table_tests;
#[cfg(test)]
#[path = "table_profile_tests.rs"]
mod tests;
