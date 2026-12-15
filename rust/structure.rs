//! Static checks on a saved model. A cached result never counts as a formula.

use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::{BufReader, Seek},
    path::Path,
    sync::LazyLock,
};

use calamine::{Data, Reader, SheetType, Xlsx};
use regex::Regex;
use rust_xlsxwriter::row_col_to_cell;
use serde::Serialize;

use crate::{
    inputs::space, python_text::quote, table_profile::excel_label, workbook::SHEETS,
    workbook_output::ExportResult,
};

#[path = "structure_inputs.rs"]
mod inputs;
#[path = "structure_xml.rs"]
mod xml;

/// Layout findings in worksheet order, without recalculating the workbook.
#[derive(Debug, Serialize)]
pub struct StructureReport {
    pub passed: bool,
    pub failures: Vec<String>,
    pub checks_run: usize,
}

impl StructureReport {
    fn fail(&mut self, message: String) {
        self.passed = false;
        self.failures.push(message);
    }

    // Bound the expansion of empty positions in sparse rectangular ranges.
    // Keep the diagnostics for cells that were actually supplied.
    fn skip_gap(&mut self) -> bool {
        const TRUNCATED: &str = "Too many missing cells. Remaining gaps were not checked.";
        if self.failures.len() < 10_000 {
            return false;
        }
        if !self.failures.iter().any(|message| message == TRUNCATED) {
            self.fail(TRUNCATED.to_owned());
        }
        true
    }
}

type Position = (u32, u16);
type Sheet = BTreeMap<Position, Cell>;

enum Kind {
    Value,
    Formula,
    Special,
}

struct Cell {
    value: Data,
    kind: Kind,
    input: bool,
}

impl Cell {
    fn saved(style: xml::CellInfo, formula: Option<String>, value: calamine::DataRef<'_>) -> Self {
        let (value, kind) = match formula {
            _ if style.table => (Data::String("what-if Data Table".into()), Kind::Special),
            _ if style.array => (Data::String("array formula".into()), Kind::Special),
            Some(text) => (Data::String(format!("={text}")), Kind::Formula),
            None => (Data::from(value), Kind::Value),
        };
        Self {
            value,
            kind,
            input: style.input,
        }
    }

    fn number(&self) -> bool {
        matches!(self.value, Data::Int(_)) || matches!(self.value, Data::Float(n) if n.is_finite())
    }

    fn label(&self) -> String {
        excel_label(&self.value).trim_matches(space).to_owned()
    }

    fn shown(&self) -> String {
        match &self.value {
            Data::String(text) => quote(text),
            _ => excel_label(&self.value),
        }
    }
}

/// Check period headings, calculation formulas, ties and named blue inputs.
/// The returned report includes all layout failures, including what-if tables
/// in hidden worksheets. This is independent of the numerical model check.
///
/// # Errors
/// Returns an error for unreadable XLSX parts, inconsistent worksheet data,
/// or invalid named ranges. Very sparse ranges can produce a partial
/// failure report, marked explicitly in `failures`.
pub fn verify_structure(path: &Path) -> Result<StructureReport, String> {
    inspect(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn inspect(path: &Path) -> ExportResult<StructureReport> {
    let mut file = File::open(path)?;
    let markup = xml::read(&mut file)?;
    file.rewind()?;
    let mut book = Xlsx::new(BufReader::new(file))?;
    check_workbook(&mut book, markup)
}

fn check_workbook(
    book: &mut Xlsx<BufReader<File>>,
    markup: xml::Markup,
) -> ExportResult<StructureReport> {
    let sheets = book.sheets_metadata().to_vec();
    if sheets.len() != markup.sheets.len() || book.defined_names().len() != markup.scopes.len() {
        return Err("inconsistent worksheet or defined name records".into());
    }
    let mut report = check_tabs(&sheets);
    if !report.passed {
        return Ok(report);
    }
    let [drivers, calculations, _] = SHEETS;
    let mut model = Sheet::new();
    let mut assumptions = Sheet::new();
    let mut tables = Vec::new();
    for (sheet, info) in sheets.iter().zip(markup.sheets) {
        if sheet.typ != SheetType::WorkSheet {
            continue;
        }
        report.checks_run += 2; // Sheet-scoped names and what-if tables.
        let name = sheet.name.as_str();
        let target = match name {
            _ if name == calculations => Some(&mut model),
            _ if name == drivers => Some(&mut assumptions),
            _ if info.iter().any(|cell| cell.table) => None,
            _ => continue,
        };
        read_sheet(book, name, info, target, &mut tables)?;
    }
    check_model(&model, &mut report);
    inputs::check(
        &assumptions,
        book.defined_names(),
        &markup.scopes,
        &sheets,
        &mut report,
    )?;
    for failure in tables {
        report.fail(failure);
    }
    Ok(report)
}

fn check_tabs(sheets: &[calamine::Sheet]) -> StructureReport {
    let mut report = StructureReport {
        passed: true,
        failures: vec![],
        checks_run: 2,
    };
    for required in &SHEETS[..2] {
        if !sheets
            .iter()
            .any(|s| s.name == *required && s.typ == SheetType::WorkSheet)
        {
            report.fail(format!("{required} sheet is missing"));
        }
    }
    report
}

fn read_sheet(
    book: &mut Xlsx<BufReader<File>>,
    name: &str,
    info: Vec<xml::CellInfo>,
    mut target: Option<&mut Sheet>,
    tables: &mut Vec<String>,
) -> ExportResult<()> {
    let mut reader = book.worksheet_cells_reader(name)?;
    for style in info {
        let cell = reader
            .next_cell_with_formula()?
            .ok_or("missing worksheet cell")?;
        let (row, col) = cell.pos;
        if row >= 1_048_576 || col >= 16_384 {
            return Err(format!("cell outside Excel bounds on {name}").into());
        }
        let col = col as u16;
        if style.table {
            tables.push(format!(
                "{name}!{}: what-if Data Table formula is not allowed",
                row_col_to_cell(row, col)
            ));
        }
        let Some(sheet) = &mut target else { continue };
        let saved = Cell::saved(style, cell.formula, cell.value);
        if saved.value == Data::Empty {
            continue;
        }
        if sheet.insert((row, col), saved).is_some() {
            return Err(
                format!("duplicate cell on {name} at {}", row_col_to_cell(row, col)).into(),
            );
        }
    }
    if reader.next_cell_with_formula()?.is_some() {
        return Err(format!("unmatched worksheet cells on {name}").into());
    }
    Ok(())
}

fn check_headers(model: &Sheet, last_col: u16, report: &mut StructureReport) {
    report.checks_run += 1;
    if last_col == 0 {
        report.fail("Model sheet has no month columns".into());
    }
    let mut seen = HashSet::new();
    for col in 1..=last_col {
        let label = model.get(&(0, col)).map_or_else(String::new, Cell::label);
        if label.is_empty() {
            report.fail(format!("Model header month {col}: empty period label"));
        } else if !seen.insert(label.clone()) {
            report.fail(format!(
                "Model header month {col}: duplicate period label {}",
                quote(&label)
            ));
        }
    }
}

fn check_model(model: &Sheet, report: &mut StructureReport) {
    let last_col = model.keys().map(|&(_, col)| col).max().unwrap_or(0);
    let last_row = model.keys().next_back().map_or(0, |&(row, _)| row);
    check_headers(model, last_col, report);
    let checks: HashSet<_> = model
        .iter()
        .filter_map(|(&(row, col), cell)| {
            (row > 0 && col == 0 && cell.label().starts_with("check_")).then_some(row)
        })
        .collect();
    for row in 1..=last_row {
        report.checks_run += 1;
        let label = model.get(&(row, 0)).map_or_else(String::new, Cell::label);
        if label.is_empty() {
            if !model.contains_key(&(row, 0)) && report.skip_gap() {
                return;
            }
            report.fail(format!("Model row {}: missing line label", row + 1));
            continue;
        }
        for col in 1..=last_col {
            let cell = model.get(&(row, col));
            if cell.is_none() && report.skip_gap() {
                return;
            }
            report.checks_run += 1;
            check_cell(
                cell,
                || format!("Model {label} month {col}"),
                checks.contains(&row),
                &checks,
                report,
            );
        }
    }
    report.checks_run += 1;
    if checks.is_empty() {
        report.fail(
            "Model sheet has no check_ row: add at least one self-check that evaluates to zero"
                .into(),
        );
    }
}

fn check_cell(
    cell: Option<&Cell>,
    at: impl Fn() -> String,
    is_check: bool,
    checks: &HashSet<u32>,
    report: &mut StructureReport,
) {
    let Some(Cell {
        value: Data::String(formula),
        kind: Kind::Formula,
        input,
    }) = cell
    else {
        let shown = cell.map_or_else(|| "None".to_owned(), Cell::shown);
        report.fail(format!("{}: value is not a formula ({shown})", at()));
        return;
    };
    let (functions, outside) = formula_parts(formula, checks);
    for function in functions {
        report.checks_run += 1;
        if !["SUM", "MIN", "MAX", "IF"]
            .iter()
            .any(|name| function.eq_ignore_ascii_case(name))
        {
            report.fail(format!(
                "{}: forbidden function {function} in {formula}",
                at()
            ));
        }
    }
    if is_check {
        report.checks_run += 1;
        if !outside {
            report.fail(format!(
                "{}: check does not reference the model ({formula})",
                at()
            ));
        }
    }
    if *input {
        report.fail(format!(
            "{}: calculation cell carries the input colour",
            at()
        ));
    }
}

fn reference_rows(token: &str, start: Option<u32>) -> Option<(u32, u32)> {
    static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\$?([A-Za-z]{1,3})\$?([0-9]{1,7})$").expect("Excel cell pattern")
    });
    if let Some((left, right)) = token.split_once(':') {
        let row = |s: &str| s.trim().trim_start_matches('$').parse::<u32>().ok();
        return Some((row(left)?, row(right)?));
    }
    let reference = REFERENCE.captures(token)?;
    if rust_xlsxwriter::column_name_to_number(&reference[1].to_ascii_uppercase()) >= 16_384 {
        return None;
    }
    let row = reference[2].parse::<u32>().ok()?;
    Some((start.unwrap_or(row), row))
}

fn formula_parts<'a>(formula: &'a str, checks: &HashSet<u32>) -> (Vec<&'a str>, bool) {
    let mut functions = Vec::new();
    let mut outside = false;
    let mut other_sheet = false;
    let mut range_start = None;
    for found in crate::hardcodes::TOKEN.find_iter(formula) {
        let token = found.as_str();
        let after = &formula[found.end()..];
        if token.starts_with('#') || formula[..found.start()].ends_with('#') {
            other_sheet = false;
            range_start = None;
            continue;
        }
        if token.ends_with('!') || after.starts_with('!') {
            other_sheet = !token
                .trim_end_matches('!')
                .trim_matches('\'')
                .eq_ignore_ascii_case("Model");
            continue;
        }
        let after = after.trim_start_matches(space);
        let start = range_start.take();
        if token.starts_with(|ch: char| ch.is_alphabetic() || matches!(ch, '_' | '\\'))
            && after.starts_with('(')
        {
            functions.push(token);
        } else if !outside && let Some((first, last)) = reference_rows(token, start) {
            let (low, high) = (first.min(last), first.max(last));
            outside = low > 0
                && high <= 1_048_576
                && (other_sheet || (low - 1..high).any(|row| !checks.contains(&row)));
            range_start = after.starts_with(':').then_some(last);
        }
        other_sheet = false;
    }
    (functions, outside)
}

#[cfg(test)]
#[path = "structure_tests.rs"]
mod tests;
