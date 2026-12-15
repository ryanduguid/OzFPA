//! Capture and score the forecasts used by the workspace learning loop.

use std::{fmt::Write as _, sync::LazyLock};

use indexmap::IndexMap;
use regex::Regex;
use serde::Deserialize;
use yaml_serde::{Mapping, Value};

use crate::{
    CompanyWorkspace, Score,
    cash13_exports::{yaml_float, yaml_label},
    entity::{Entity, periods, year},
    inputs::parse,
    model::monthly_cashflow,
    monthly::{MonthlyTable, aggregate, default_lines},
    score::{active, score},
    workspace_admin::{MEMORY, print_error},
    workspace_learning::{Finite, SavedScore, SavedSnapshot, check_record_slug, snapshot_value},
    workspace_storage as storage,
};

const FORECASTS: &[&str] = &["forecasts"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Capture {
    label: String,
    created: String,
    assumptions: Entity,
    forecast_by_month: Option<MonthlyTable>,
    #[serde(default = "default_lines")]
    score_lines: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observations {
    actuals: Option<IndexMap<String, Value>>,
    actuals_by_month: Option<MonthlyTable>,
    weights: Option<Mapping>,
}

#[derive(Deserialize)]
struct Calendar {
    start_month: String,
    #[serde(default = "year")]
    horizon_months: usize,
}

fn snapshot_name(slug: &str) -> Result<String, String> {
    check_record_slug(slug, "snapshot")?;
    Ok(format!("{slug}.snapshot.yaml"))
}

impl CompanyWorkspace {
    /// Save a forecast's assumptions, label and selected predictions.
    ///
    /// The YAML input contains `label`, `created`, `assumptions` and optional
    /// `score_lines` and `forecast_by_month`. Omit the forecast table to run the
    /// monthly cash model. A supplied table must match every configured month.
    /// The returned map contains the same predictions as the saved snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid assumptions or predictions, unsafe paths,
    /// or an existing snapshot without explicit replacement.
    pub fn capture_snapshot(
        &self,
        slug: &str,
        input: &str,
        overwrite: bool,
    ) -> Result<IndexMap<String, f64>, String> {
        let name = snapshot_name(slug)?;
        let mut input: Capture = parse(input)?;
        // Preserve the original seasonality shares so every replay normalises
        // the same inputs once.
        let assumptions = yaml_value(&input.assumptions)?;
        let forecast = if let Some(table) = input.forecast_by_month {
            let (_, months) = input.assumptions.check_assumptions()?;
            match_months(&table, &months, "forecast")?;
            table
        } else {
            monthly_cashflow(input.assumptions)?
        };
        let predicted = aggregate(
            &forecast,
            input.score_lines.iter().map(String::as_str),
            true,
        )?;
        let record = Value::Mapping(Mapping::from_iter([
            (Value::from("label"), Value::from(input.label)),
            (Value::from("created"), Value::from(input.created)),
            (Value::from("assumptions"), assumptions),
            (Value::from("predicted"), yaml_value(&predicted)?),
            (Value::from("score"), Value::Null),
        ]));
        let text = snapshot_text(&record)?;
        let storage = self.storage();
        let root = self.root_path().join(MEMORY);
        let _lock = storage.lock().map_err(print_error)?;
        let published = if overwrite {
            storage::write(&storage.memory, &root, FORECASTS, &name, &text, true)
        } else {
            storage::write_new(&storage.memory, &root, FORECASTS, &name, &text)
        };
        published.map_err(print_error)?;
        Ok(predicted)
    }

    /// Score a saved snapshot against aggregate or monthly actuals.
    ///
    /// Supply `actuals` or `actuals_by_month` and optional `weights`. Monthly
    /// actuals must cover the complete saved forecast window. Only positively
    /// weighted lines enter the score. Rescoring requires explicit replacement.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid evidence, malformed saved records, unsafe
    /// paths, a missing snapshot or a score which cannot be published.
    pub fn score_snapshot(
        &self,
        slug: &str,
        input: &str,
        overwrite: bool,
    ) -> Result<Score, String> {
        let name = snapshot_name(slug)?;
        let input: Observations = parse(input)?;
        let storage = self.storage();
        let _lock = storage.lock().map_err(print_error)?;
        let text = storage::read(&storage.memory, FORECASTS, &name)
            .map_err(print_error)?
            .ok_or_else(|| format!("snapshot not found: {name}"))?;
        let mut record = snapshot_value(&text)?;
        let result = input.apply(&mut record, &name, overwrite)?;
        storage::write(
            &storage.memory,
            &self.root_path().join(MEMORY),
            FORECASTS,
            &name,
            &snapshot_text(&record)?,
            true,
        )
        .map_err(print_error)?;
        Ok(result)
    }
}

impl Observations {
    fn apply(&self, record: &mut Value, name: &str, overwrite: bool) -> Result<Score, String> {
        let snapshot = SavedSnapshot::from_saved_value(record.clone())?;
        if snapshot.score.is_some() && !overwrite {
            return Err(format!("snapshot already scored: {name}"));
        }
        let lines = if self.weights.is_some() {
            snapshot.predicted.keys().cloned().collect()
        } else {
            default_lines()
        };
        let weights = active(&lines, self.weights.as_ref())?;
        let result = self.score(&snapshot, record, &weights)?;
        let fields = record
            .as_mapping_mut()
            .ok_or("snapshot must be a YAML mapping")?;
        fields.insert(
            Value::from("score"),
            yaml_value(&saved_score(&result, &weights))?,
        );
        Ok(result)
    }

    fn score(
        &self,
        snapshot: &SavedSnapshot,
        record: &Value,
        weights: &[(&str, f64)],
    ) -> Result<Score, String> {
        let predicted = |line: &str| {
            snapshot
                .predicted
                .get(line)
                .map(|value| value.0)
                .ok_or_else(|| format!("snapshot is missing a prediction for {line}"))
        };
        match (&self.actuals, &self.actuals_by_month) {
            (Some(actuals), None) => score(weights, &|line| {
                let actual = actuals
                    .get(line)
                    .and_then(Value::as_f64)
                    .filter(|value| value.is_finite())
                    .ok_or_else(|| format!("actuals need a finite {line}"))?;
                Ok((predicted(line)?, actual))
            }),
            (None, Some(actuals)) => {
                match_months(actuals, &snapshot_months(record)?, "actual")?;
                let values = aggregate(actuals, weights.iter().map(|&(line, _)| line), false)?;
                score(weights, &|line| Ok((predicted(line)?, values[line])))
            }
            _ => Err("supply exactly one of actuals and actuals_by_month".into()),
        }
    }
}

fn snapshot_months(record: &Value) -> Result<Vec<String>, String> {
    let assumptions = record
        .get("assumptions")
        .ok_or("snapshot needs assumptions")?;
    let calendar: Calendar = yaml_serde::from_value(assumptions.clone())
        .map_err(|error| format!("snapshot calendar: {error}"))?;
    let (_, months) = periods(&calendar.start_month, calendar.horizon_months)?;
    Ok(months)
}

fn match_months(table: &MonthlyTable, expected: &[String], label: &str) -> Result<(), String> {
    if !table.keys().eq(expected) {
        return Err(format!(
            "{label} periods must match the configured forecast months"
        ));
    }
    Ok(())
}

fn saved_score(score: &Score, weights: &[(&str, f64)]) -> SavedScore {
    let lines = || weights.iter().map(|&(line, _)| line);
    SavedScore {
        fitness: Finite(score.fitness),
        per_line: lines()
            .map(|line| (line.into(), Finite(score.per_line[line])))
            .collect(),
        weights: lines()
            .map(|line| (line.into(), Finite(score.weights[line])))
            .collect(),
        actual_signs: Some(
            lines()
                .map(|line| (line.into(), score.actual_signs[line]))
                .collect(),
        ),
    }
}

fn yaml_value(record: &impl serde::Serialize) -> Result<Value, String> {
    yaml_serde::to_value(record).map_err(|error| error.to_string())
}

pub(crate) fn verify_preserved(output: &str, record: &Value) -> Result<(), String> {
    if snapshot_value(output)? != *record {
        return Err("could not preserve snapshot values in YAML".into());
    }
    Ok(())
}

pub(crate) fn snapshot_text(record: &Value) -> Result<String, String> {
    let mut output = String::new();
    write_yaml(&mut output, record, 0)?;
    output.push('\n');
    verify_preserved(&output, record)?;
    Ok(output)
}

// Quote strings and emit exponents with PyYAML's float syntax. Preserve
// tagged metadata from an older record when adding or replacing its score.
fn write_yaml(out: &mut String, input: &Value, indent: usize) -> Result<(), String> {
    match input {
        Value::Null => out.push_str("null"),
        Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Value::Number(number) => {
            if let Some(value) = number
                .as_f64()
                .filter(|value| number.is_f64() && value.is_finite())
            {
                out.push_str(&yaml_float(value));
            } else {
                write!(out, "{number}").expect("writing to a string");
            }
        }
        Value::String(value) => out.push_str(&yaml_label(value)),
        Value::Sequence(values) => write_sequence(out, values, indent)?,
        Value::Mapping(values) => write_mapping(out, values, indent)?,
        Value::Tagged(tagged) => {
            let tag = tagged.tag.to_string();
            let name = tag
                .strip_prefix("!ozfpa-")
                .ok_or_else(|| format!("cannot save snapshot YAML tag {tag}"))?;
            check_metadata(name, &tagged.value)?;
            write!(out, "!!{name} ").expect("writing to a string");
            write_yaml(out, &tagged.value, indent)?;
        }
    }
    Ok(())
}

fn write_sequence(out: &mut String, values: &[Value], indent: usize) -> Result<(), String> {
    out.push('[');
    for (index, value) in values.iter().enumerate() {
        if index != 0 {
            out.push_str(", ");
        }
        write_yaml(out, value, indent)?;
    }
    out.push(']');
    Ok(())
}

fn write_mapping(out: &mut String, values: &Mapping, indent: usize) -> Result<(), String> {
    out.push('{');
    for (index, (key, value)) in values.iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        write!(out, "\n{:width$}", "", width = indent + 2).expect("writing to a string");
        write_yaml(out, key, indent + 2)?;
        out.push_str(": ");
        write_yaml(out, value, indent + 2)?;
    }
    if !values.is_empty() {
        write!(out, "\n{:indent$}", "").expect("writing to a string");
    }
    out.push('}');
    Ok(())
}

fn check_metadata(tag: &str, value: &Value) -> Result<(), String> {
    static BASE64: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?\z")
            .expect("base64 metadata pattern")
    });
    let valid = match tag {
        "timestamp" => true, // validated when the saved YAML is read
        "binary" => value.as_str().is_some_and(|encoded| {
            let compact: String = encoded
                .chars()
                .filter(|ch| !ch.is_ascii_whitespace())
                .collect();
            BASE64.is_match(&compact)
        }),
        "set" => value.is_mapping(),
        "pairs" | "omap" => value.as_sequence().is_some_and(|items| {
            items
                .iter()
                .all(|item| item.as_mapping().is_some_and(|pair| pair.len() == 1))
        }),
        _ => false,
    };
    if !valid {
        return Err(format!("invalid !!{tag} snapshot metadata"));
    }
    Ok(())
}
