//! Inspect the monthly model without calculating formulas or changing the workbook.

use std::{path::Path, sync::LazyLock};

use calamine::{DataRef, DataType, Xlsx, XlsxError, open_workbook};
use regex::Regex;
use rust_xlsxwriter::row_col_to_cell;
use serde::Serialize;

use crate::{inputs::space, python_text::decimal_digit, table_profile::excel_label};

/// Constants used by the monthly model, including its cash rounding factor.
pub const KERNEL_LITERALS: &[f64] = &[0.0, 1.0, 12.0, 30.0, 4e-15];

/// One number found in the model, in worksheet and then formula order.
#[derive(Debug, PartialEq, Serialize)]
pub struct Hardcode {
    pub cell: String,
    pub line: String,
    pub value: f64,
    pub in_formula: bool,
}

/// A clean report has no typed numbers or unexpected formula constants.
#[derive(Debug, Serialize)]
pub struct HardcodeReport {
    pub passed: bool,
    pub hardcodes: Vec<Hardcode>,
    pub cells_checked: usize,
}

pub(crate) static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    // Consume quotes and references in order. A sheet name may contain a
    // double quote, and a table column can be entirely numeric.
    Regex::new(concat!(
        r#""(?:[^"]|"")*""#,
        r"|'(?:[^']|'')*'!",
        r"|(?i:#DIV/0!)",
        r"|\[(?:'[\[\]#'@]|[^'\]])*\]",
        r"|\$?\d+\s*:\s*\$?\d+",
        r"|\$?[\p{L}\p{Nl}\p{No}_\\][\p{L}\p{N}_.]*(?:\$\d+)?",
        r"|((?:\d+\.?\d*|\.\d+)(?:[Ee][+-]?\d+)?)",
    ))
    .expect("Excel model tokens")
});

/// Return numeric literals in order, applying unary signs and percentages.
/// Ignore references, names, quoted text, sheet names and whole-number powers.
///
/// # Errors
///
/// Reject a literal that cannot be represented as a finite number.
pub fn formula_literals(formula: &str) -> Result<Vec<f64>, String> {
    let body = formula.trim_start_matches('=');
    let mut found = Vec::new();
    for token in TOKEN.captures_iter(body) {
        let Some(number) = token.get(1) else { continue };
        let mut before = body[..number.start()].trim_end_matches(space);
        let mut negative = false;
        while let Some(prefix) = before.strip_suffix(['+', '-']) {
            let prefix = prefix.trim_end_matches(space);
            if !prefix.is_empty() && !prefix.ends_with(|c| "(,{;=<>+-*/^&".contains(c)) {
                break;
            }
            negative ^= before.ends_with('-');
            before = prefix;
        }
        let raw = number.as_str();
        let percent = body[number.end()..]
            .trim_start_matches(space)
            .starts_with('%');
        if !percent && before.ends_with('^') && !raw.contains(['.', 'e', 'E']) {
            continue;
        }
        let parsed = if raw.is_ascii() {
            raw.parse::<f64>()
        } else {
            raw.chars().map(decimal_digit).collect::<String>().parse()
        };
        let mut value = parsed
            .ok()
            .filter(|n| n.is_finite())
            .ok_or_else(|| format!("formula literal {raw} is not a finite number"))?;
        if percent {
            value /= 100.0;
        }
        found.push(if negative { -value } else { value });
    }
    Ok(found)
}

/// Check the labelled rows below the contiguous month headings starting at B1.
/// An allowed magnitude applies only inside formulas. A typed number always counts.
/// The reader visits saved cells once and ignores cached results of formulas.
///
/// # Errors
///
/// Reject unreadable workbooks, missing sheets, unordered cells and non-finite numbers.
pub fn hardcode_report(
    path: &Path,
    sheet: &str,
    allowed: &[f64],
) -> Result<HardcodeReport, String> {
    if allowed.iter().any(|value| !value.is_finite()) {
        return Err("allowed formula constants must be finite".into());
    }
    let mut workbook: Xlsx<_> =
        open_workbook(path).map_err(|error: XlsxError| error.to_string())?;
    let mut cells = workbook
        .worksheet_cells_reader(sheet)
        .map_err(|error| match error {
            XlsxError::WorksheetNotFound(_) => format!("{sheet} sheet is missing"),
            _ => error.to_string(),
        })?;
    let mut hardcodes = Vec::new();
    let mut cells_checked = 0;
    let mut last_column = 0;
    let mut label = String::new();
    let mut labelled_row = None;
    let mut previous = None;
    while let Some(cell) = cells
        .next_cell_with_formula()
        .map_err(|error| error.to_string())?
    {
        let (row, column) = cell.pos;
        if previous.is_some_and(|pos| pos >= cell.pos) || row >= 1_048_576 || column >= 16_384 {
            return Err(format!(
                "invalid or unordered cell in {sheet} at row {}, column {}",
                u64::from(row) + 1,
                u64::from(column) + 1
            ));
        }
        previous = Some(cell.pos);
        if row == 0 {
            let blank = cell.formula.is_none()
                && match &cell.value {
                    DataRef::Empty | DataRef::SharedString("") => true,
                    DataRef::String(text) => text.is_empty(),
                    _ => false,
                };
            if column == last_column + 1 && !blank {
                last_column = column;
            }
            continue;
        }
        if column == 0 {
            label = match cell.formula {
                Some(formula) => format!("={formula}"),
                None => excel_label(&cell.value.into()),
            };
            labelled_row = (!label.trim_matches(space).is_empty()).then_some(row);
            continue;
        }
        if labelled_row != Some(row) || column > last_column {
            continue;
        }
        let coordinate = || row_col_to_cell(row, column as u16);
        let mut record = |value: f64, in_formula| {
            hardcodes.push(Hardcode {
                cell: coordinate(),
                line: label.clone(),
                value,
                in_formula,
            });
        };
        if let Some(formula) = cell.formula {
            for value in
                formula_literals(&formula).map_err(|error| format!("{}: {error}", coordinate()))?
            {
                if !allowed.iter().any(|allowed| allowed.abs() == value.abs()) {
                    record(value, true);
                }
            }
        } else {
            match cell.value {
                DataRef::Empty | DataRef::Bool(_) => continue,
                DataRef::Int(_) | DataRef::Float(_) => {
                    let value = cell
                        .value
                        .as_f64()
                        .filter(|n| n.is_finite())
                        .ok_or_else(|| format!("{} is not a finite number", coordinate()))?;
                    record(value, false);
                }
                _ => {}
            }
        }
        cells_checked += 1;
    }
    Ok(HardcodeReport {
        passed: hardcodes.is_empty(),
        hardcodes,
        cells_checked,
    })
}

#[cfg(test)]
#[path = "hardcodes_tests.rs"]
mod tests;
