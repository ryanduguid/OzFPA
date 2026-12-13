//! Score the same calendar months on both sides of a forecast.

use std::collections::BTreeMap;

use chrono::{Datelike, Months, NaiveDate};
use serde::Deserialize;
use yaml_serde::{Mapping, Value};

use crate::Score;
use crate::actuals::Amount;
use crate::inputs::{parse, parse_date};
use crate::score::{active, check_actual, forecast_sum, score, sum};

/// Rows keyed by YYYY-MM. Each row maps line names to their reported values.
/// Only the fields needed for active lines must be numbers.
pub type MonthlyTable = BTreeMap<String, BTreeMap<String, Value>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    actuals_by_month: MonthlyTable,
    forecast_by_month: Option<MonthlyTable>,
    #[serde(default = "default_lines")]
    score_lines: Vec<String>,
    weights: Option<Mapping>,
}

pub(crate) fn default_lines() -> Vec<String> {
    ["ending_cash", "ebitda", "revenue", "gross_margin"]
        .map(String::from)
        .into()
}

pub(crate) fn ordinal(day: NaiveDate) -> i32 {
    day.year() * 12 + day.month() as i32
}

pub(crate) fn month_start(key: &str) -> Result<NaiveDate, String> {
    parse_date(&format!("{key}-01")).map_err(|_| format!("expected a YYYY-MM month, got {key}"))
}

pub(crate) fn months<T>(rows: &BTreeMap<String, T>, consecutive: bool) -> Result<(), String> {
    let mut next = None;
    for key in rows.keys() {
        let day = month_start(key)?;
        if consecutive && next.is_some_and(|expected| day != expected) {
            return Err(format!("missing month before {key}"));
        }
        next = day.checked_add_months(Months::new(1));
    }
    Ok(())
}

pub(crate) fn number(
    row: &BTreeMap<String, Value>,
    month: &str,
    line: &str,
) -> Result<Amount, String> {
    if let Some(Value::Number(n)) = row.get(line) {
        let value = Amount::from(n.clone());
        if value.value().is_finite() {
            return Ok(value);
        }
    }
    Err(format!("{month} needs a finite {line}"))
}

fn total(rows: &MonthlyTable, line: &str, forecast: bool) -> Result<f64, String> {
    if line == "ending_cash" {
        let (month, row) = rows.last_key_value().expect("nonempty period");
        return Ok(number(row, month, line)?.value());
    }
    // The reference keeps all-integer forecast columns exact until the final
    // conversion. Actuals convert each entry before compensated addition.
    let mut exact = forecast.then_some(0_i128);
    let mut values = Vec::with_capacity(rows.len());
    for (month, row) in rows {
        let value = number(row, month, line)?;
        exact = match (exact, value) {
            (Some(acc), Amount::Integer(n)) => Some(acc + n),
            _ => None,
        };
        values.push(value.value());
    }
    let result = if forecast {
        exact.map_or_else(|| forecast_sum(&values), |n| n as f64)
    } else {
        sum(values)
    };
    if !result.is_finite() {
        return Err(format!("non-finite total for {line}"));
    }
    Ok(result)
}

pub(crate) fn aggregate<'a>(
    rows: &MonthlyTable,
    lines: impl Iterator<Item = &'a str>,
    forecast: bool,
) -> Result<BTreeMap<&'a str, f64>, String> {
    let mut totals = BTreeMap::new();
    let mut needs_margin = false;
    for line in lines {
        if line == "gross_margin" {
            needs_margin = true;
        } else {
            totals.insert(line, total(rows, line, forecast)?);
        }
    }
    if needs_margin {
        let value = |name| {
            totals
                .get(name)
                .copied()
                .map_or_else(|| total(rows, name, forecast), Ok)
        };
        let revenue = value("revenue")?;
        let profit = value("gross_profit")?;
        totals.insert(
            "gross_margin",
            if revenue == 0.0 {
                0.0
            } else {
                profit / revenue
            },
        );
    }
    Ok(totals)
}

impl Input {
    fn compare(
        &self,
        predict: impl FnOnce() -> Result<MonthlyTable, String>,
    ) -> Result<Score, String> {
        if self.actuals_by_month.is_empty() {
            return Err("need a nonempty set of actual months".into());
        }
        months(&self.actuals_by_month, true)?;
        let weights = active(&self.score_lines, self.weights.as_ref())?;
        let lines = || weights.iter().map(|&(line, _)| line);
        let actual = aggregate(&self.actuals_by_month, lines(), false)
            .map_err(|e| format!("actual: {e}"))?;
        // Reject unscorable evidence before invoking the caller's fit.
        for (line, value) in &actual {
            check_actual(line, *value)?;
        }
        let forecast = predict()?;
        if !self.actuals_by_month.keys().eq(forecast.keys()) {
            return Err("forecast months must match the actual months being scored".into());
        }
        let predicted =
            aggregate(&forecast, lines(), true).map_err(|e| format!("forecast: {e}"))?;
        score(&weights, &|line| Ok((predicted[line], actual[line])))
    }
}

/// Score saved monthly forecast and actual tables over one consecutive window.
/// Supply `forecast_by_month`, `actuals_by_month` and optional `score_lines` and
/// `weights` in YAML. This checks the months, but cannot establish how a saved
/// forecast was fitted. Use [holdout_backtest] to split before fitting.
pub fn monthly_actuals_score(config: &str) -> Result<Score, String> {
    let mut input: Input = parse(config)?;
    let forecast = input
        .forecast_by_month
        .take()
        .ok_or("missing forecast_by_month")?;
    input.compare(|| Ok(forecast))
}

/// Reserve the final `holdout` consecutive months for scoring. The callback
/// receives only earlier actuals, which may have gaps. Return the forecast
/// rows for exactly the reserved months. Omit `forecast_by_month` from the YAML.
///
/// ```
/// use au_fpa_pack::{MonthlyTable, holdout_backtest};
///
/// let history = "score_lines: [revenue]
/// actuals_by_month:
///   2026-06: {revenue: 90}
///   2026-07: {revenue: 100}";
/// let score = holdout_backtest(history, 1, |training| {
///     // Predict July by carrying forward the June observation.
///     Ok(MonthlyTable::from([("2026-07".into(), training["2026-06"].clone())]))
/// })?;
/// assert_eq!(score.per_line["revenue"], -0.1);
/// # Ok::<(), String>(())
/// ```
pub fn holdout_backtest(
    config: &str,
    holdout: usize,
    fit: impl FnOnce(&MonthlyTable) -> Result<MonthlyTable, String>,
) -> Result<Score, String> {
    let mut input: Input = parse(config)?;
    if input.forecast_by_month.is_some() {
        return Err("supply the holdout forecast through the fitting callback".into());
    }
    let mut training = std::mem::take(&mut input.actuals_by_month);
    if holdout == 0 || holdout >= training.len() {
        return Err("need at least one training month and one held-out month".into());
    }
    let first = training
        .keys()
        .nth(training.len() - holdout)
        .unwrap()
        .clone();
    input.actuals_by_month = training.split_off(&first);
    months(&training, false)?;
    input.compare(|| fit(&training))
}
