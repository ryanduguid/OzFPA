//! Export the native weekly forecast and its requested scenario comparison.

use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

use rust_xlsxwriter::{Workbook, Worksheet, XlsxError};
use same_file::Handle;
use serde::Serialize;

use crate::workbook_output::{
    ExportResult, destination_with_missing_parents, existing_output, save_workbook,
};
use crate::{Facility, Forecast, Summary, cash13};

/// The saved workbook, base results and requested scenario comparison.
#[derive(Debug, Serialize)]
pub struct Cash13Workbook {
    pub workbook_path: PathBuf,
    pub weeks: usize,
    pub closing_cash: f64,
    pub runway: Cash13Runway,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scenarios: Option<Vec<Summary>>,
}

/// Base cash trough and breach weeks, plus capacity when a facility is present.
#[derive(Debug, Serialize)]
pub struct Cash13Runway {
    pub min_cash: f64,
    pub min_week: usize,
    pub first_negative_week: Option<usize>,
    pub negative_weeks: Vec<usize>,
    #[serde(flatten)]
    pub facility: Option<Facility>,
}

impl From<&Summary> for Cash13Runway {
    fn from(base: &Summary) -> Self {
        Self {
            min_cash: base.min_cash,
            min_week: base.min_week,
            first_negative_week: base.first_negative_week,
            negative_weeks: base.negative_weeks.clone(),
            facility: base.facility.clone(),
        }
    }
}

/// Save a weekly cash forecast and, when supplied, its scenario comparison.
///
/// File aliases of either input are refused. The JSON receipt requires a UTF-8
/// resolved output path. Output directories are made after the forecast passes.
pub fn cash13_workbook(
    config: impl AsRef<Path>,
    path: impl AsRef<Path>,
    scenarios: Option<&Path>,
) -> Result<Cash13Workbook, String> {
    from_files(config.as_ref(), path.as_ref(), scenarios).map_err(|error| error.to_string())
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
    write(&forecast, scenarios.is_some(), &destination, &[]).map_err(|error| error.to_string())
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
    existing_output(&destination, &inputs)?;
    let has_scenarios = scenarios.is_some();
    let forecast = cash13(&config, scenarios.as_ref().map(|(yaml, _)| yaml.as_str()))?;
    write(&forecast, has_scenarios, &destination, &inputs)?;
    let base = &forecast.scenarios[0];
    Ok(Cash13Workbook {
        workbook_path: destination,
        weeks: forecast.weekly.len(),
        closing_cash: base.ending_cash,
        runway: base.into(),
        scenarios: has_scenarios.then_some(forecast.scenarios),
    })
}

fn write(
    forecast: &Forecast,
    has_scenarios: bool,
    destination: &Path,
    inputs: &[(&Handle, &str)],
) -> ExportResult<()> {
    let mut workbook = build_workbook(forecast, has_scenarios)?;
    let parent = destination
        .parent()
        .ok_or("the workbook needs an output directory")?;
    fs::create_dir_all(parent)?;
    save_workbook(&mut workbook, destination, inputs)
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
    Ok(workbook)
}

fn forecast_sheet(sheet: &mut Worksheet, forecast: &Forecast) -> Result<(), XlsxError> {
    sheet.set_name("Forecast")?;
    sheet.write_row(
        0,
        0,
        [
            "week",
            "receipts",
            "disbursements",
            "net_cash",
            "ending_cash",
        ],
    )?;
    if forecast.weekly[0].headroom.is_some() {
        sheet.write_string(0, 5, "headroom")?;
    }
    for week in &forecast.weekly {
        let row = week.week as u32;
        sheet.write_number(row, 0, row)?;
        sheet.write_row(
            row,
            1,
            [
                week.receipts,
                week.disbursements,
                week.net_cash,
                week.ending_cash,
            ]
            .map(workbook_number),
        )?;
        if let Some(headroom) = week.headroom {
            sheet.write_number(row, 5, workbook_number(headroom))?;
        }
    }
    Ok(())
}

fn scenarios_sheet(sheet: &mut Worksheet, scenarios: &[Summary]) -> Result<(), XlsxError> {
    sheet.set_name("Scenarios")?;
    sheet.write_row(
        0,
        0,
        [
            "scenario",
            "min_cash",
            "min_week",
            "first_negative_week",
            "negative_weeks",
        ],
    )?;
    let ending = if scenarios[0].facility.is_some() {
        sheet.write_row(
            0,
            5,
            [
                "min_headroom",
                "first_headroom_breach_week",
                "headroom_breach_weeks",
            ],
        )?;
        8
    } else {
        5
    };
    sheet.write_string(0, ending, "ending_cash")?;
    for (index, scenario) in scenarios.iter().enumerate() {
        let row = index as u32 + 1;
        sheet.write_string(row, 0, &scenario.scenario)?;
        sheet.write_number(row, 1, workbook_number(scenario.min_cash))?;
        sheet.write_number(row, 2, scenario.min_week as u32)?;
        if let Some(week) = scenario.first_negative_week {
            sheet.write_number(row, 3, week as u32)?;
        }
        write_weeks(sheet, row, 4, &scenario.negative_weeks)?;
        if let Some(facility) = &scenario.facility {
            sheet.write_number(row, 5, workbook_number(facility.min_headroom))?;
            if let Some(week) = facility.first_headroom_breach_week {
                sheet.write_number(row, 6, week as u32)?;
            }
            write_weeks(sheet, row, 7, &facility.headroom_breach_weeks)?;
        }
        sheet.write_number(row, ending, workbook_number(scenario.ending_cash))?;
    }
    Ok(())
}

// The Python workbook writer emits 16 significant digits for numeric cells.
fn workbook_number(value: f64) -> f64 {
    let rounded = format!("{value:.15e}")
        .parse::<f64>()
        .expect("formatted workbook number");
    if rounded.is_finite() { rounded } else { value }
}

fn write_weeks(
    sheet: &mut Worksheet,
    row: u32,
    column: u16,
    weeks: &[usize],
) -> Result<(), XlsxError> {
    if !weeks.is_empty() {
        let text = weeks
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        sheet.write_string(row, column, text)?;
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
    fn workbook_cells_use_the_python_writers_precision() {
        assert_eq!(workbook_number(183914.22999999998), 183914.23);
        assert_eq!(workbook_number(0.000010100000000000001), 0.0000101);
        assert_eq!(workbook_number(f64::MAX), f64::MAX);
    }
}
