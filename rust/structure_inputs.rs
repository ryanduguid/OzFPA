//! Workbook names and the cells controlled by each named input.

use std::collections::HashSet;

use calamine::{Sheet as Tab, SheetType};
use regex::Regex;
use rust_xlsxwriter::{column_name_to_number, row_col_to_cell};

use super::{ExportResult, LazyLock, Position, Sheet, StructureReport, quote};
use crate::workbook::INPUT_COLOUR;

const BUILTINS: &[&str] = &[
    "_xlnm.print_area",
    "_xlnm.print_titles",
    "_xlnm._filterdatabase",
    "_xlnm.criteria",
    "_xlnm.database",
    "_xlnm.extract",
    "_xlnm.consolidate_area",
    "_xlnm.sheet_title",
];

pub(super) fn check(
    cells: &Sheet,
    names: &[(String, String)],
    scopes: &[Option<usize>],
    sheets: &[Tab],
    report: &mut StructureReport,
) -> ExportResult<()> {
    let mut globals = HashSet::new();
    let mut locals = vec![Vec::new(); sheets.len()];
    let mut covered = HashSet::new();
    for ((name, expression), scope) in names.iter().zip(scopes) {
        if let Some(index) = *scope {
            locals
                .get_mut(index)
                .ok_or("invalid defined name scope")?
                .push(name);
            continue;
        }
        if !globals.insert(name.to_lowercase()) {
            return Err(format!("duplicate workbook name {name}").into());
        }
        report.checks_run += 1;
        check_driver(cells, &mut covered, name, expression, report)?;
    }
    for (&pos, cell) in cells {
        if cell.number() {
            report.checks_run += 1;
            if !covered.contains(&pos) {
                report.fail(format!(
                    "Assumptions!{}: numeric driver is not covered by a named input",
                    row_col_to_cell(pos.0, pos.1)
                ));
            }
        }
    }
    check_scope(sheets, locals, &globals, report);
    Ok(())
}

fn check_driver(
    cells: &Sheet,
    covered: &mut HashSet<Position>,
    name: &str,
    expression: &str,
    report: &mut StructureReport,
) -> ExportResult<()> {
    let Some(destinations) = destinations(expression) else {
        report.fail(format!(
            "input {name}: expected a cell or range on the Assumptions sheet"
        ));
        return Ok(());
    };
    if destinations.iter().any(|(sheet, _)| sheet != "Assumptions") {
        let shown = destinations
            .iter()
            .map(|(sheet, range)| format!("({}, {})", quote(sheet), quote(range)))
            .collect::<Vec<_>>();
        report.fail(format!(
            "input {name}: drivers must live on the Assumptions sheet, found [{}]",
            shown.join(", ")
        ));
        return Ok(());
    }
    for (_, range) in destinations {
        check_range(cells, covered, name, range, report)?;
    }
    Ok(())
}

fn check_range(
    cells: &Sheet,
    covered: &mut HashSet<Position>,
    name: &str,
    range: &str,
    report: &mut StructureReport,
) -> ExportResult<()> {
    let (first, last) = range.split_once(':').unwrap_or((range, range));
    let (top, left) = position(first)?;
    let (bottom, right) = position(last)?;
    if bottom < top || right < left {
        return Err(format!("input {name}: reversed range {range}").into());
    }
    'rows: for row in top..=bottom {
        for col in left..=right {
            report.checks_run += 1;
            let reason = match cells.get(&(row, col)) {
                None if report.skip_gap() => break 'rows,
                Some(cell) if !matches!(cell.kind, super::Kind::Value) => {
                    "contains a formula; drivers hold values"
                }
                Some(cell) if cell.number() => {
                    covered.insert((row, col));
                    if cell.input {
                        continue;
                    }
                    &format!("is not styled as an input (font colour {INPUT_COLOUR:06X})")
                }
                _ => "is not a number",
            };
            report.fail(format!("input {name} (Assumptions!{range}): {reason}"));
        }
    }
    Ok(())
}

fn check_scope(
    sheets: &[Tab],
    locals: Vec<Vec<&String>>,
    globals: &HashSet<String>,
    report: &mut StructureReport,
) {
    for (sheet, names) in sheets.iter().zip(locals) {
        if sheet.typ != SheetType::WorkSheet {
            continue;
        }
        for name in names {
            let key = name.to_lowercase();
            if BUILTINS.contains(&key.as_str()) {
                continue;
            }
            let reason = if globals.contains(&key) {
                "shadows a workbook-scoped defined name"
            } else {
                "is not allowed; drivers must be workbook-scoped on the Assumptions sheet"
            };
            report.fail(format!(
                "{}: sheet-scoped defined name {} {reason}",
                sheet.name,
                quote(name)
            ));
        }
    }
}

// Consume the entire name, including disjoint ranges and quoted sheet names.
fn destinations(mut text: &str) -> Option<Vec<(String, &str)>> {
    static PART: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*('(?:[^']|'')*'|[^'!,\s]+)!(\$?[A-Za-z]{1,3}\$?[0-9]+(?::\$?[A-Za-z]{1,3}\$?[0-9]+)?)\s*")
            .expect("named range pattern")
    });
    let mut parts = Vec::new();
    loop {
        let found = PART.captures(text)?;
        let sheet = found[1].trim_matches('\'').replace("''", "'");
        parts.push((sheet, found.get(2)?.as_str()));
        text = &text[found[0].len()..];
        if text.is_empty() {
            return Some(parts);
        }
        text = text.strip_prefix(',')?;
    }
}

fn position(address: &str) -> ExportResult<Position> {
    let address = address.trim_start_matches('$');
    let col = address.trim_end_matches(|ch: char| ch == '$' || ch.is_ascii_digit());
    let row = address[col.len()..]
        .trim_start_matches('$')
        .parse::<u32>()?;
    let col = column_name_to_number(&col.to_ascii_uppercase());
    if !(1..=1_048_576).contains(&row) || col >= 16_384 {
        return Err(format!("named cell outside Excel bounds: {address}").into());
    }
    Ok((row - 1, col))
}
