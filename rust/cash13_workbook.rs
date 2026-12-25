//! Export a weekly or monthly forecast and its optional scenario comparison.

use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

use rust_xlsxwriter::{ExcelDateTime, Format, Workbook, Worksheet, XlsxError};
use same_file::Handle;
use serde::Serialize;

use crate::workbook_output::{
    ExportResult, check_output, destination_with_missing_parents, save_workbook,
};
use crate::{
    Facility, Forecast, LiquidityCovenant, MonthlyTable, Summary, Week, cash13,
    monthly::month_start,
};

/// The saved workbook, base results and requested scenario comparison.
#[derive(Debug, Serialize)]
pub struct Cash13Workbook {
    pub workbook_path: PathBuf,
    pub weeks: usize,
    pub closing_cash: f64,
    pub runway: Cash13Runway,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scenarios: Option<Vec<Summary>>,
    /// The configuration's notes, also on the workbook's Notes sheet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Base cash trough and breach weeks, plus capacity when a facility is present and
/// floor breaches when the configuration sets `min_liquidity`.
#[derive(Debug, Serialize)]
pub struct Cash13Runway {
    pub min_cash: f64,
    pub min_week: usize,
    pub first_negative_week: Option<usize>,
    pub negative_weeks: Vec<usize>,
    #[serde(flatten)]
    pub facility: Option<Facility>,
    #[serde(flatten)]
    pub liquidity_covenant: Option<LiquidityCovenant>,
}

impl From<&Summary> for Cash13Runway {
    fn from(base: &Summary) -> Self {
        Self {
            min_cash: base.min_cash,
            min_week: base.min_week,
            first_negative_week: base.first_negative_week,
            negative_weeks: base.negative_weeks.clone(),
            facility: base.facility.clone(),
            liquidity_covenant: base.liquidity_covenant.clone(),
        }
    }
}

/// Save a weekly cash forecast and, when supplied, its scenario comparison.
///
/// File aliases of either input are refused, and so is any other existing file
/// unless `overwrite` is true. The JSON receipt requires a UTF-8 resolved
/// output path. Output directories are made after the forecast passes.
pub fn cash13_workbook(
    config: impl AsRef<Path>,
    path: impl AsRef<Path>,
    scenarios: Option<&Path>,
    overwrite: bool,
) -> Result<Cash13Workbook, String> {
    from_files(config.as_ref(), path.as_ref(), scenarios, overwrite)
        .map_err(|error| error.to_string())
}

/// Save a weekly workbook from YAML already in memory.
///
/// An explicitly supplied empty list still writes a Scenarios sheet with the
/// base case. Use [cash13_workbook] when the inputs come from files.
pub fn cash13_to_excel(
    config: &str,
    scenarios: Option<&str>,
    path: impl AsRef<Path>,
) -> Result<(), String> {
    let forecast = cash13(config, scenarios)?;
    let destination = xlsx_destination(path.as_ref()).map_err(|error| error.to_string())?;
    write(&forecast, scenarios.is_some(), &destination, &[], true)
        .map_err(|error| error.to_string())
}

/// Write a monthly forecast to an XLSX file, optionally with a Scenarios sheet.
///
/// Month keys become first-of-month Excel dates. Columns follow the table's key
/// order. Supply the same set of numeric, text or boolean columns in every row.
/// Text cells are literal, including labels starting with `=`. The destination
/// is replaced only after all cells and the staged workbook have been checked.
pub fn forecast_to_excel(
    forecast: &MonthlyTable,
    path: impl AsRef<Path>,
    comparison: Option<&[Summary]>,
) -> Result<(), String> {
    monthly_export(forecast, path.as_ref(), comparison).map_err(|error| error.to_string())
}

fn monthly_export(
    forecast: &MonthlyTable,
    path: &Path,
    comparison: Option<&[Summary]>,
) -> ExportResult<()> {
    let destination = xlsx_destination(path)?;
    let mut workbook = Workbook::new();
    monthly_sheet(workbook.add_worksheet(), forecast)?;
    if let Some(scenarios) = comparison {
        check_scenarios(scenarios)?;
        scenarios_sheet(workbook.add_worksheet(), scenarios)?;
    }
    save(&mut workbook, &destination, &[], true)
}

fn monthly_sheet(sheet: &mut Worksheet, forecast: &MonthlyTable) -> ExportResult<()> {
    sheet.set_name("Forecast")?;
    let Some(first) = forecast.values().next() else {
        return Ok(());
    };
    if first.len() >= 16_384 {
        return Err("too many forecast columns for an Excel worksheet".into());
    }
    for (index, name) in first.keys().enumerate() {
        sheet.write_string(0, index as u16 + 1, name)?;
    }
    let date = Format::new().set_num_format("YYYY-MM-DD HH:MM:SS");
    for (index, (month, cells)) in forecast.iter().enumerate() {
        if cells.keys().ne(first.keys()) {
            return Err(format!("{month} has different forecast columns").into());
        }
        let row = u32::try_from(index + 1)?;
        let start = month_start(month)?;
        let first_day = ExcelDateTime::from_ymd(start.year() as u16, start.month() as u8, 1)?;
        sheet.write_datetime_with_format(row, 0, &first_day, &date)?;
        for (column, value) in cells.values().enumerate() {
            write_cell(sheet, row, column as u16 + 1, value)?;
        }
    }
    Ok(())
}

fn write_cell(
    sheet: &mut Worksheet,
    row: u32,
    column: u16,
    value: &yaml_serde::Value,
) -> ExportResult<()> {
    use yaml_serde::Value;
    match value {
        Value::Number(n) => {
            let x = n
                .as_f64()
                .filter(|x| x.is_finite())
                .ok_or("financial reporting values must be finite numbers")?;
            sheet.write_number(row, column, workbook_number(x))?;
        }
        Value::String(text) => {
            sheet.write_string(row, column, text)?;
        }
        Value::Bool(value) => {
            sheet.write_boolean(row, column, *value)?;
        }
        _ => return Err("forecast values must be finite; missing cells are not reportable".into()),
    }
    Ok(())
}

fn check_scenarios(scenarios: &[Summary]) -> ExportResult<()> {
    let first = scenarios
        .first()
        .ok_or("the scenario comparison has no rows")?;
    for s in scenarios {
        if s.facility.is_some() != first.facility.is_some() {
            return Err("scenario facility columns must match".into());
        }
        if s.liquidity_covenant.is_some() != first.liquidity_covenant.is_some() {
            return Err("scenario liquidity columns must match".into());
        }
        if !s.min_cash.is_finite()
            || !s.ending_cash.is_finite()
            || s.facility
                .as_ref()
                .is_some_and(|f| !f.min_headroom.is_finite())
        {
            return Err("financial reporting values must be finite numbers".into());
        }
        let facility = s.facility.as_ref();
        let covenant = s.liquidity_covenant.as_ref();
        for week in [
            Some(s.min_week),
            s.first_negative_week,
            facility.and_then(|f| f.first_headroom_breach_week),
            covenant.and_then(|c| c.first_min_liquidity_breach_week),
        ]
        .into_iter()
        .flatten()
        {
            u32::try_from(week)?;
        }
    }
    Ok(())
}

fn open_yaml(path: &Path) -> ExportResult<(String, Handle)> {
    let mut file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut yaml = String::new();
    file.read_to_string(&mut yaml)?;
    Ok((yaml, Handle::from_file(file)?))
}

fn xlsx_destination(path: &Path) -> ExportResult<PathBuf> {
    let destination = destination_with_missing_parents(path)?;
    if !destination
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xlsx"))
    {
        return Err("the workbook must be an .xlsx path".into());
    }
    Ok(destination)
}

fn from_files(
    config: &Path,
    path: &Path,
    scenarios: Option<&Path>,
    overwrite: bool,
) -> ExportResult<Cash13Workbook> {
    let destination = xlsx_destination(path)?;
    if destination.to_str().is_none() {
        return Err("the workbook receipt needs a UTF-8 output path".into());
    }
    let (config, config_handle) = open_yaml(config)?;
    let scenarios = scenarios.map(open_yaml).transpose()?;
    let mut inputs = vec![(
        &config_handle,
        "the workbook must not overwrite the configuration",
    )];
    if let Some((_, handle)) = &scenarios {
        inputs.push((handle, "the workbook must not overwrite the scenarios file"));
    }
    check_output(&destination, &inputs, overwrite)?;
    let has_scenarios = scenarios.is_some();
    let forecast = cash13(&config, scenarios.as_ref().map(|(yaml, _)| yaml.as_str()))?;
    write(&forecast, has_scenarios, &destination, &inputs, overwrite)?;
    let base = &forecast.scenarios[0];
    Ok(Cash13Workbook {
        workbook_path: destination,
        weeks: forecast.weekly.len(),
        closing_cash: base.ending_cash,
        runway: base.into(),
        scenarios: has_scenarios.then_some(forecast.scenarios),
        notes: forecast.notes,
    })
}

fn write(
    forecast: &Forecast,
    has_scenarios: bool,
    destination: &Path,
    inputs: &[(&Handle, &str)],
    overwrite: bool,
) -> ExportResult<()> {
    let mut workbook = build_workbook(forecast, has_scenarios)?;
    save(&mut workbook, destination, inputs, overwrite)
}

fn save(
    workbook: &mut Workbook,
    destination: &Path,
    inputs: &[(&Handle, &str)],
    overwrite: bool,
) -> ExportResult<()> {
    let parent = destination
        .parent()
        .ok_or("the workbook needs an output directory")?;
    fs::create_dir_all(parent)?;
    save_workbook(workbook, destination, inputs, overwrite)
}

pub(crate) fn build_workbook(
    forecast: &Forecast,
    has_scenarios: bool,
) -> Result<Workbook, XlsxError> {
    let mut workbook = Workbook::new();
    forecast_sheet(workbook.add_worksheet(), forecast)?;
    if has_scenarios {
        scenarios_sheet(workbook.add_worksheet(), &forecast.scenarios)?;
    }
    if !forecast.notes.is_empty() {
        let sheet = workbook.add_worksheet();
        sheet.set_name("Notes")?;
        sheet.write_string(0, 0, "note")?;
        for (row, note) in (1..).zip(&forecast.notes) {
            sheet.write_string(row, 0, note)?;
        }
    }
    Ok(workbook)
}

/// The amounts this week carries, named and ordered as the Python forecast's columns.
fn amounts(week: &Week) -> impl Iterator<Item = (&'static str, f64)> {
    [
        ("receipts", Some(week.receipts)),
        ("disbursements", Some(week.disbursements)),
        ("facility_draws", week.facility_draws),
        ("facility_repayments", week.facility_repayments),
        ("auto_draws", week.auto_draws),
        ("auto_repayments", week.auto_repayments),
        ("net_cash", Some(week.net_cash)),
        ("ending_cash", Some(week.ending_cash)),
        ("drawn_balance", week.drawn_balance),
        ("available_facility", week.available_facility),
        ("headroom", week.headroom),
    ]
    .into_iter()
    .filter_map(|(name, amount)| Some((name, amount?)))
}

fn forecast_sheet(sheet: &mut Worksheet, forecast: &Forecast) -> Result<(), XlsxError> {
    sheet.set_name("Forecast")?;
    sheet.write_string(0, 0, "week")?;
    let names: Vec<_> = amounts(&forecast.weekly[0]).map(|(name, _)| name).collect();
    let floor = names.len() as u16 + 1;
    sheet.write_row(0, 1, names)?;
    if forecast.weekly[0].min_liquidity_breach.is_some() {
        sheet.write_string(0, floor, "min_liquidity_breach")?;
    }
    for week in &forecast.weekly {
        let row = week.week as u32;
        sheet.write_number(row, 0, row)?;
        let values = amounts(week).map(|(_, amount)| workbook_number(amount));
        sheet.write_row(row, 1, values)?;
        if let Some(breach) = week.min_liquidity_breach {
            sheet.write_boolean(row, floor, breach)?;
        }
    }
    Ok(())
}

fn scenarios_sheet(sheet: &mut Worksheet, scenarios: &[Summary]) -> Result<(), XlsxError> {
    sheet.set_name("Scenarios")?;
    let mut names = vec![
        "scenario",
        "min_cash",
        "min_week",
        "first_negative_week",
        "negative_weeks",
    ];
    if scenarios[0].facility.is_some() {
        names.extend([
            "min_headroom",
            "first_headroom_breach_week",
            "headroom_breach_weeks",
        ]);
    }
    if scenarios[0].liquidity_covenant.is_some() {
        names.extend([
            "first_min_liquidity_breach_week",
            "min_liquidity_breach_weeks",
        ]);
    }
    names.push("ending_cash");
    sheet.write_row(0, 0, names)?;
    for (index, scenario) in scenarios.iter().enumerate() {
        scenario_row(sheet, index as u32 + 1, scenario)?;
    }
    Ok(())
}

fn scenario_row(sheet: &mut Worksheet, row: u32, scenario: &Summary) -> Result<(), XlsxError> {
    sheet.write_string(row, 0, &scenario.scenario)?;
    sheet.write_number(row, 1, workbook_number(scenario.min_cash))?;
    sheet.write_number(row, 2, scenario.min_week as u32)?;
    let first = scenario.first_negative_week;
    write_weeks(sheet, row, 3, first, &scenario.negative_weeks)?;
    let mut column = 5;
    if let Some(facility) = &scenario.facility {
        sheet.write_number(row, column, workbook_number(facility.min_headroom))?;
        let first = facility.first_headroom_breach_week;
        write_weeks(
            sheet,
            row,
            column + 1,
            first,
            &facility.headroom_breach_weeks,
        )?;
        column += 3;
    }
    if let Some(covenant) = &scenario.liquidity_covenant {
        let first = covenant.first_min_liquidity_breach_week;
        write_weeks(
            sheet,
            row,
            column,
            first,
            &covenant.min_liquidity_breach_weeks,
        )?;
        column += 2;
    }
    sheet.write_number(row, column, workbook_number(scenario.ending_cash))?;
    Ok(())
}

// The Python workbook writer emits 16 significant digits for numeric cells.
fn workbook_number(value: f64) -> f64 {
    let rounded = format!("{value:.15e}")
        .parse::<f64>()
        .expect("formatted workbook number");
    if rounded.is_finite() { rounded } else { value }
}

/// The first week as a number, then every week as text in the next column.
fn write_weeks(
    sheet: &mut Worksheet,
    row: u32,
    column: u16,
    first: Option<usize>,
    weeks: &[usize],
) -> Result<(), XlsxError> {
    if let Some(week) = first {
        sheet.write_number(row, column, week as u32)?;
    }
    if !weeks.is_empty() {
        let text = weeks
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        sheet.write_string(row, column + 1, text)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_memory_export_writes_base_comparison_to_new_folder() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("new").join("forecast.xlsx");
        cash13_to_excel("opening_cash: 500", Some("scenarios: []"), &target).unwrap();
        let file = File::open(target).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        assert!(archive.by_name("xl/worksheets/sheet2.xml").is_ok());
    }

    #[test]
    fn in_memory_export_refuses_a_folder_at_the_output_path() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("forecast.xlsx");
        let kept = target.join("kept.txt");
        fs::create_dir(&target).unwrap();
        fs::write(&kept, "keep").unwrap();
        assert_eq!(
            cash13_to_excel("opening_cash: 500", None, &target).unwrap_err(),
            "forecast.xlsx is not a regular file; choose another output path"
        );
        assert_eq!(fs::read_to_string(kept).unwrap(), "keep");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn workbook_cells_use_the_python_writers_precision() {
        assert_eq!(workbook_number(183914.22999999998), 183914.23);
        assert_eq!(workbook_number(0.000010100000000000001), 0.0000101);
        assert_eq!(workbook_number(f64::MAX), f64::MAX);
    }
}
