//! Australian economic driver series from saved RBA and ABS CSV text.
//!
//! Ports the parsing in `pyfpa/au/drivers.py`. Downloads stay in Python:
//! these functions read text the caller has already fetched or saved.

use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
};

use chrono::{Datelike, NaiveDate};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::{
    driver_snapshot::{exact_floats, objects, retrieved_date, skip_reason},
    inputs::space,
    python_text::parse_float,
    xero_csv::{quoted, quoted_list, table_rows},
};

/// Location of the RBA statistical table CSV files.
pub const RBA_BASE: &str = "https://www.rba.gov.au/statistics/tables/csv";
/// Location of the ABS Indicator API.
pub const ABS_BASE: &str = "https://indicator.api.abs.gov.au/v1";
/// RBA series name, its table file and the id in the table's 'Series ID' row.
pub const RBA_SERIES: &[(&str, (&str, &str))] = &[
    ("cash_rate_target", ("f1-data.csv", "FIRMMCRTD")),
    ("aud_usd", ("f11.1-data.csv", "FXRUSD")),
    ("twi", ("f11.1-data.csv", "FXRTWI")),
];
/// ABS series name and its Indicator API dataflow.
pub const ABS_DATAFLOWS: &[(&str, &str)] = &[
    ("cpi_monthly", "CPI_H"),
    ("cpi_quarterly", "CPI_Q_H"),
    ("wpi", "WPI_H"),
    ("awote", "AWE_H"),
    ("ppi_final_demand", "PPI_FD_H"),
    ("retail_trade", "RT_H"),
    ("labour_force", "LF_H"),
];
/// ABS series name and the observation frequency it promises: `M`, `Q` or `S`.
pub const ABS_FREQUENCIES: &[(&str, &str)] = &[
    ("cpi_monthly", "M"),
    ("cpi_quarterly", "Q"),
    ("wpi", "Q"),
    ("awote", "S"),
    ("ppi_final_demand", "Q"),
    ("retail_trade", "M"),
    ("labour_force", "M"),
];

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
// Python str.splitlines() breaks a line at each of these and at "\r\n".
const LINE_BREAKS: [char; 9] = [
    '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
];

type Rows<'a> = Vec<Vec<Cow<'a, str>>>;

/// One driver series with its provenance. Field order is the snapshot's key order.
/// `load_snapshot` is the Python-compatible reader: deserialising this type
/// directly with serde skips its whole-file checks and also accepts serde's
/// positional array form.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DriverSeries {
    pub name: String,
    /// `rba` or `abs`.
    pub source: String,
    pub source_url: String,
    pub series_id: String,
    /// Read only as `YYYY-MM-DD`.
    #[serde(deserialize_with = "retrieved_date")]
    pub retrieved: NaiveDate,
    #[serde(default)]
    pub units: String,
    /// Reference base period reported by ABS (for example, `Sep 2025 = 100.0`).
    #[serde(default)]
    pub base_period: String,
    #[serde(default)]
    pub frequency: String,
    /// The ABS column selection that isolated the series.
    #[serde(default)]
    pub dimensions: IndexMap<String, String>,
    /// Period to value, read from JSON numbers without rounding error.
    #[serde(default, deserialize_with = "exact_floats")]
    pub data: IndexMap<String, f64>,
    #[serde(default, deserialize_with = "objects")]
    pub skipped_observations: Vec<SkippedObservation>,
}

/// A source row left out of `data`, with its stripped period text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedObservation {
    pub period: String,
    /// Read only from its JSON string.
    #[serde(deserialize_with = "skip_reason")]
    pub reason: SkipReason,
}

/// Why a row was left out of `data`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkipReason {
    #[serde(rename = "missing value")]
    MissingValue,
    #[serde(rename = "invalid period")]
    InvalidPeriod,
    #[serde(rename = "invalid value")]
    InvalidValue,
}

impl DriverSeries {
    fn new(
        name: &str,
        source: &str,
        source_url: String,
        series_id: &str,
        retrieved: NaiveDate,
        units: &str,
        frequency: &str,
    ) -> Self {
        Self {
            name: name.into(),
            source: source.into(),
            source_url,
            series_id: series_id.into(),
            retrieved,
            units: units.into(),
            base_period: String::new(),
            frequency: frequency.into(),
            dimensions: IndexMap::new(),
            data: IndexMap::new(),
            skipped_observations: Vec::new(),
        }
    }
}

/// Read one `RBA_SERIES` entry from the text of its saved RBA table CSV.
///
/// Rows start at the first line beginning `Title,`; the column is the first
/// whose 'Series ID' cell is the series id. Dates are `DD-Mon-YYYY` or
/// `YYYY-MM-DD`; within a month the latest date wins and `data` is in date
/// order. Blank values, unreadable values such as `n/a`, blank dates and
/// well-formed days missing from the calendar are skipped and recorded. Refuses an unknown name, a missing
/// 'Title' or 'Series ID' row or series id, a row wider than the 'Title' row,
/// any other date spelling, a non-finite value and 2 different values for one
/// date.
pub fn rba_series(name: &str, csv: &str, retrieved: NaiveDate) -> Result<DriverSeries, String> {
    let (table, series_id) = lookup(RBA_SERIES, name, "RBA series")?;
    let text = csv
        .strip_prefix('\u{feff}')
        .unwrap_or(csv)
        .replace("\r\n", "\n")
        .replace(LINE_BREAKS, "\n");
    let start = if text.starts_with("Title,") {
        0
    } else {
        text.find("\nTitle,")
            .ok_or("no line starts with 'Title,'")?
            + 1
    };
    let rows = rows(&text[start..])?;
    let id_row = rows
        .iter()
        .position(|row| row[0] == "Series ID")
        .ok_or_else(|| format!("no 'Series ID' metadata row in {table}"))?;
    let column = rows[id_row]
        .iter()
        .position(|cell| *cell == series_id)
        .ok_or_else(|| format!("series id {series_id} not present in {table}"))?;
    let units = rows
        .iter()
        .find(|row| row[0] == "Units")
        .map_or("", |row| &row[column]);
    let url = format!("{RBA_BASE}/{table}");
    let mut series = DriverSeries::new(name, "rba", url, series_id, retrieved, units, "M");
    let observations = &rows[id_row + 1..];
    series.data = rba_data(
        observations,
        column,
        series_id,
        &mut series.skipped_observations,
    )?;
    Ok(series)
}

fn rba_data(
    rows: &[Vec<Cow<str>>],
    column: usize,
    series_id: &str,
    skipped: &mut Vec<SkippedObservation>,
) -> Result<IndexMap<String, f64>, String> {
    let mut days = BTreeMap::new();
    for row in rows {
        let date = |raw: &str| {
            calendar_day(raw).ok_or_else(|| {
                let raw = quoted(raw);
                format!("unsupported date {raw} for {series_id}; use DD-Mon-YYYY or YYYY-MM-DD")
            })
        };
        let Some((day, value)) = observe(&row[0], &row[column], series_id, date, skipped)? else {
            continue;
        };
        if days
            .insert(day, value)
            .is_some_and(|earlier| earlier != value)
        {
            return Err(format!("conflicting observations for {series_id} on {day}"));
        }
    }
    let month = |day: NaiveDate| format!("{:04}-{:02}", day.year(), day.month());
    Ok(days
        .into_iter()
        .map(|(day, value)| (month(day), value))
        .collect())
}

/// Read one `ABS_DATAFLOWS` entry from saved SDMX-CSV text.
///
/// Each `(column, value)` of `dimensions` keeps the rows whose cell equals the
/// value. The rest must hold a single unit and a single series; `data` keeps
/// source order. Periods are `YYYY-MM`, `YYYY-Qn` or `YYYYQn`. Blank values,
/// unreadable values such as `n/a`, blank periods and out-of-range months or
/// quarters are skipped and recorded. Refuses an unknown name, an empty,
/// unnamed or repeated header, missing time or value columns, an unknown
/// dimension, a row wider than the header, months 13 to 99 in years 1 to 12
/// (pandas reads most of them as other dates), any other period spelling, a period of the
/// wrong frequency, a non-finite value, a repeated period and a selection with
/// no observations.
pub fn abs_series(
    name: &str,
    csv: &str,
    retrieved: NaiveDate,
    dimensions: &IndexMap<String, String>,
) -> Result<DriverSeries, String> {
    let dataflow = lookup(ABS_DATAFLOWS, name, "ABS dataflow")?;
    let expected = lookup(ABS_FREQUENCIES, name, "ABS dataflow")?;
    // utf-8-sig removes one BOM and pandas another; table_rows strips the second.
    let mut rows = rows(csv.strip_prefix('\u{feff}').unwrap_or(csv))?;
    if rows.is_empty() {
        return Err("No columns to parse from file".into());
    }
    let header = rows.remove(0);
    let (time, obs) = abs_columns(&header, dataflow)?;
    let (units, base_period) = abs_select(&header, &mut rows, [time, obs], dimensions)?;
    let url = format!("{ABS_BASE}/data/{dataflow}/csv");
    let mut series = DriverSeries::new(name, "abs", url, dataflow, retrieved, &units, expected);
    series.base_period = base_period;
    series.dimensions.clone_from(dimensions);
    for row in &rows {
        let period = |raw: &str| abs_key(raw, name, dataflow, expected);
        let skipped = &mut series.skipped_observations;
        let Some((key, value)) = observe(&row[time], &row[obs], dataflow, period, skipped)? else {
            continue;
        };
        if series.data.insert(key.clone(), value).is_some() {
            return Err(format!(
                "duplicate ABS period {key}: select a single series with dimensions"
            ));
        }
    }
    if series.data.is_empty() {
        return Err("no ABS observations match the selected dimensions".into());
    }
    Ok(series)
}

fn abs_columns(header: &[Cow<str>], dataflow: &str) -> Result<(usize, usize), String> {
    for (index, column) in header.iter().enumerate() {
        if column.is_empty() || header[..index].contains(column) {
            return Err(format!(
                "ABS column {} is unnamed or repeated",
                quoted(column)
            ));
        }
    }
    match (
        find(header, &["TIME_PERIOD", "TIME"]),
        find(header, &["OBS_VALUE"]),
    ) {
        (Some(time), Some(obs)) => Ok((time, obs)),
        _ => Err(format!(
            "unexpected SDMX-CSV shape for {dataflow}: columns {}",
            quoted_list(header.iter().map(|column| &**column))
        )),
    }
}

/// Collect the single distinct non-empty value in an optional attribute column.
fn single_attribute(
    header: &[Cow<str>],
    rows: &Rows,
    names: &[&str],
    label: &str,
) -> Result<(Option<usize>, String), String> {
    let col = find(header, names);
    let values: HashSet<&str> = col.map_or_else(HashSet::new, |index| {
        rows.iter()
            .map(|row| &*row[index])
            .filter(|val| !val.is_empty())
            .collect()
    });
    if values.len() > 1 {
        return Err(format!(
            "ambiguous ABS {label}; select a single series with dimensions"
        ));
    }
    Ok((
        col,
        values.into_iter().next().unwrap_or_default().to_owned(),
    ))
}

/// Apply the selection, then return the single unit and optional base period.
fn abs_select(
    header: &[Cow<str>],
    rows: &mut Rows,
    reserved: [usize; 2],
    dimensions: &IndexMap<String, String>,
) -> Result<(String, String), String> {
    for (column, wanted) in dimensions {
        let index = header
            .iter()
            .position(|name| name == column)
            .filter(|index| !reserved.contains(index))
            .ok_or_else(|| format!("unknown ABS dimension {}", quoted(column)))?;
        rows.retain(|row| row[index] == *wanted);
    }
    let (_, units) = single_attribute(header, rows, &["UNIT_MEASURE", "UNIT"], "units")?;
    let (base_col, base_period) = single_attribute(
        header,
        rows,
        &["BASE_PERIOD", "REFERENCE BASE PERIOD"],
        "base period",
    )?;
    // Observation attributes such as OBS_STATUS may change within one series.
    let columns: Vec<usize> = (0..header.len())
        .filter(|&index| {
            index != reserved[0]
                && Some(index) != base_col
                && !header[index].to_uppercase().starts_with("OBS_")
        })
        .collect();
    let series: HashSet<Vec<&str>> = rows
        .iter()
        .map(|row| columns.iter().map(|&index| &*row[index]).collect())
        .collect();
    if series.len() > 1 {
        return Err("ambiguous ABS dimensions; select a single series with dimensions".into());
    }
    Ok((units, base_period))
}

fn find(header: &[Cow<str>], names: &[&str]) -> Option<usize> {
    header
        .iter()
        .position(|column| names.contains(&column.to_uppercase().as_str()))
}

fn abs_key(
    raw: &str,
    name: &str,
    dataflow: &str,
    expected: &str,
) -> Result<Option<String>, String> {
    match abs_period(raw) {
        None => Err(format!(
            "unsupported ABS period {}; use YYYY-MM, YYYY-Qn, YYYYQn, YYYY-Sn or YYYYSn",
            quoted(raw)
        )),
        Some(Some((_, frequency))) if frequency != expected => Err(format!(
            "ABS dataflow {dataflow} returned {frequency} observations for {}, which is {expected}: the dataflow's frequency has changed",
            quoted(name)
        )),
        Some(period) => Ok(period.map(|(key, _)| key)),
    }
}

/// `None` for an unsupported spelling, `Some(None)` for a well-formed period
/// out of range, otherwise the period key and its frequency.
fn abs_period(text: &str) -> Option<Option<(String, &'static str)>> {
    let year = text.get(..4).and_then(number)?;
    let rest = &text[4..];
    if let Some(half) = rest.strip_prefix("-S").or_else(|| rest.strip_prefix('S')) {
        let half = number(half).filter(|_| half.len() == 1)?;
        let valid = (1..=9999).contains(&year) && (1..=2).contains(&half);
        return Some(valid.then(|| (format!("{year:04}-S{half}"), "S")));
    }
    if !(1..=9999).contains(&year) {
        return None;
    }
    if let Some(quarter) = rest.strip_prefix("-Q").or_else(|| rest.strip_prefix('Q')) {
        let quarter = number(quarter).filter(|_| quarter.len() == 1)?;
        return Some(
            (1..=4)
                .contains(&quarter)
                .then(|| (format!("{year:04}Q{quarter}"), "Q")),
        );
    }
    let month = rest
        .strip_prefix('-')
        .filter(|month| month.len() == 2)
        .and_then(number)?;
    // pandas reads 0001-13 as January 0001 and 0012-99 as December 0099,
    // so Python neither skips them nor refuses them as monthly periods.
    let valid = (1..=12).contains(&month);
    (valid || month == 0 || year > 12).then(|| valid.then(|| (text.to_owned(), "M")))
}

/// Read `DD-Mon-YYYY` (any letter case) or `YYYY-MM-DD` in years 1 to 9999:
/// `None` for any other spelling, `Some(None)` for a day not on the calendar.
pub(crate) fn calendar_day(text: &str) -> Option<Option<NaiveDate>> {
    let (year, month, day) = date_fields(text)?;
    let fields = (1..=9999).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day);
    fields.then(|| NaiveDate::from_ymd_opt(year as i32, month, day))
}

fn date_fields(text: &str) -> Option<(u32, u32, u32)> {
    if !text.is_ascii() {
        return None;
    }
    let (year, month, day) = match text.as_bytes() {
        [_, _, _, _, b'-', _, _, b'-', _, _] => (&text[..4], number(&text[5..7]), &text[8..]),
        [_, _, b'-', _, _, _, b'-', _, _, _, _] => {
            let name = &text[3..6];
            let month = MONTHS
                .iter()
                .position(|month| month.eq_ignore_ascii_case(name));
            (&text[7..], month.map(|month| month as u32 + 1), &text[..2])
        }
        _ => return None,
    };
    Some((number(year)?, month?, number(day)?))
}

fn number(text: &str) -> Option<u32> {
    text.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| text.parse().ok())?
}

fn lookup<T: Copy>(table: &[(&str, T)], name: &str, kind: &str) -> Result<T, String> {
    if let Some(&(_, value)) = table.iter().find(|(key, _)| *key == name) {
        return Ok(value);
    }
    let mut names: Vec<&str> = table.iter().map(|&(key, _)| key).collect();
    names.sort_unstable();
    Err(format!(
        "unknown {kind} {}; expected one of {}",
        quoted(name),
        quoted_list(names)
    ))
}

/// pandas `read_csv(dtype=str, keep_default_na=False)` cells: rows wider than
/// the first are refused and shorter rows are padded with empty text.
fn rows(text: &str) -> Result<Rows<'_>, String> {
    let mut width = None;
    table_rows(text, ',')
        .map(|row| {
            let row = row?;
            let mut cells = row.cells;
            let width = *width.get_or_insert(cells.len());
            if cells.len() > width {
                return Err(format!(
                    "Error tokenizing data. C error: Expected {width} fields in line {}, saw {}\n",
                    row.line,
                    cells.len()
                ));
            }
            cells.resize(width, Cow::Borrowed(""));
            Ok(cells)
        })
        .collect()
}

/// Check one observation in the Python order: blank value, non-finite
/// value, period, then unreadable value. `period` refuses or classifies the
/// stripped, non-empty period text.
fn observe<T>(
    period_cell: &str,
    value_cell: &str,
    series_id: &str,
    period: impl FnOnce(&str) -> Result<Option<T>, String>,
    skipped: &mut Vec<SkippedObservation>,
) -> Result<Option<(T, f64)>, String> {
    let period_raw = period_cell.trim_matches(space);
    let value_raw = value_cell.trim_matches(space);
    let mut skip = |reason| {
        let period = period_raw.to_owned();
        skipped.push(SkippedObservation { period, reason });
        Ok(None)
    };
    if value_raw.is_empty() {
        return skip(SkipReason::MissingValue);
    }
    let value = parse_float(value_raw);
    if value.is_some_and(|value| !value.is_finite()) {
        return Err(format!(
            "non-finite observation for {series_id} on {period_raw}"
        ));
    }
    let key = if period_raw.is_empty() {
        None
    } else {
        period(period_raw)?
    };
    match (key, value) {
        (None, _) => skip(SkipReason::InvalidPeriod),
        (Some(_), None) => skip(SkipReason::InvalidValue),
        (Some(key), Some(value)) => Ok(Some((key, value))),
    }
}
