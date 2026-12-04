//! Ordered reconciliation of modelled and actual financial lines.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use yaml_serde::Value;

use crate::{
    depreciation_json::quote, entity::finite, inputs::parse, role_payments::decimal_digit,
    score::sum,
};

#[derive(Debug, Serialize)]
pub struct VarianceLine {
    pub line: String,
    pub model: f64,
    pub actual: f64,
    pub variance: f64,
    pub variance_pct: Option<f64>,
    pub within_tolerance: bool,
}

/// Compare matching line sets in actuals order. Percentages use the absolute actual.
pub fn reconcile(
    model: &IndexMap<String, f64>,
    actual: &IndexMap<String, f64>,
    tolerance: f64,
) -> Result<Vec<VarianceLine>, String> {
    if model.len() != actual.len() || actual.keys().any(|line| !model.contains_key(line)) {
        let mut different: Vec<_> = model
            .keys()
            .filter(|line| !actual.contains_key(*line))
            .chain(actual.keys().filter(|line| !model.contains_key(*line)))
            .collect();
        different.sort_unstable();
        let names = different
            .into_iter()
            .map(|line| quote(line))
            .collect::<Vec<_>>();
        return Err(format!(
            "reconciliation line sets differ: [{}]",
            names.join(", ")
        ));
    }
    actual
        .iter()
        .map(|(line, &actual)| {
            let model = model[line];
            if !model.is_finite() || !actual.is_finite() {
                return Err(format!(
                    "reconciliation {} operands must be finite",
                    quote(line)
                ));
            }
            let variance = model - actual;
            if !variance.is_finite() {
                return Err(format!(
                    "reconciliation {} variance must be finite",
                    quote(line)
                ));
            }
            let (variance_pct, within_tolerance) = if actual == 0.0 {
                let equal = model == 0.0;
                (equal.then_some(0.0), equal)
            } else {
                let pct = variance / actual.abs();
                if !pct.is_finite() {
                    return Err(format!(
                        "reconciliation {} percentage must be finite",
                        quote(line)
                    ));
                }
                (Some(pct), pct.abs() <= tolerance)
            };
            Ok(VarianceLine {
                line: line.clone(),
                model,
                actual,
                variance,
                variance_pct,
                within_tolerance,
            })
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct VarianceSummary {
    pub tolerance: f64,
    pub lines: Vec<VarianceLine>,
    pub outside_tolerance: Vec<String>,
    pub largest_variance_line: Option<String>,
    pub net_variance: f64,
}

fn check_tolerance(tolerance: f64) -> Result<(), String> {
    if tolerance.is_finite() && tolerance >= 0.0 {
        Ok(())
    } else {
        Err("tolerance must be finite and non-negative".into())
    }
}

fn summarise(lines: Vec<VarianceLine>, tolerance: f64) -> Result<VarianceSummary, String> {
    let net_variance = sum(lines.iter().map(|line| line.variance));
    finite(net_variance, "net variance")?;
    let largest_variance_line = lines
        .iter()
        .reduce(|largest, next| {
            if next.variance.abs() > largest.variance.abs() {
                next
            } else {
                largest
            }
        })
        .map(|line| line.line.clone());
    let outside_tolerance = lines
        .iter()
        .filter(|line| !line.within_tolerance)
        .map(|line| line.line.clone())
        .collect();
    Ok(VarianceSummary {
        tolerance,
        lines,
        outside_tolerance,
        largest_variance_line,
        net_variance,
    })
}

/// Reconcile and summarise using the variance summary tool's stricter tolerance.
pub fn variance_summary(
    model: &IndexMap<String, f64>,
    actual: &IndexMap<String, f64>,
    tolerance: f64,
) -> Result<VarianceSummary, String> {
    check_tolerance(tolerance)?;
    summarise(reconcile(model, actual, tolerance)?, tolerance)
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ReconciliationInput {
    model: Value,
    actual: Value,
    tolerance: Value,
}

impl Default for ReconciliationInput {
    fn default() -> Self {
        Self {
            model: Value::Null,
            actual: Value::Null,
            tolerance: Value::from(0.01),
        }
    }
}

fn float_text(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_ascii() && !text.contains('_') {
        return text.parse().ok();
    }
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().map(decimal_digit).peekable();
    while let Some(ch) = chars.next() {
        if ch != '_' {
            plain.push(ch);
        } else if !plain.as_bytes().last().is_some_and(u8::is_ascii_digit)
            || !chars.peek().is_some_and(char::is_ascii_digit)
        {
            return None;
        }
    }
    plain.parse().ok()
}

fn read_amounts(data: Value, label: &str, strict: bool) -> Result<IndexMap<String, f64>, String> {
    let Value::Mapping(rows) = data else {
        return Err(format!("{label} must be an object of line name to amount"));
    };
    rows.into_iter()
        .map(|(key, value)| {
            let Value::String(line) = key else {
                return Err(format!("{label} line names must be strings"));
            };
            let number = match &value {
                Value::Bool(flag) if !strict => Some(if *flag { 1.0 } else { 0.0 }),
                Value::String(text) if !strict => float_text(text),
                _ => value.as_f64(),
            };
            if strict && number.is_none() {
                return Err(format!("{label} line {} must be a number", quote(&line)));
            }
            Ok((line, number.unwrap_or(f64::NAN)))
        })
        .collect()
}

impl ReconciliationInput {
    fn compare(self, strict: bool) -> Result<(Vec<VarianceLine>, f64), String> {
        let tolerance = match &self.tolerance {
            Value::Bool(flag) if !strict => Some(if *flag { 1.0 } else { 0.0 }),
            value => value.as_f64(),
        };
        let tolerance = if strict {
            let value = tolerance.unwrap_or(f64::NAN);
            check_tolerance(value)?;
            value
        } else {
            tolerance.ok_or("tolerance must be a number")?
        };
        let model = read_amounts(self.model, "model", strict)?;
        let actual = read_amounts(self.actual, "actual", strict)?;
        Ok((reconcile(&model, &actual, tolerance)?, tolerance))
    }
}

/// Read model and actual amounts from a YAML or JSON mapping.
pub fn reconcile_from_config(config: &str) -> Result<Vec<VarianceLine>, String> {
    parse::<ReconciliationInput>(config)?
        .compare(false)
        .map(|(lines, _)| lines)
}

/// Read the numeric variance summary tool arguments from YAML or JSON.
pub fn variance_summary_from_config(config: &str) -> Result<VarianceSummary, String> {
    let (lines, tolerance) = parse::<ReconciliationInput>(config)?.compare(true)?;
    summarise(lines, tolerance)
}
