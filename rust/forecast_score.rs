//! Score forecasts already reduced to one value per line.

use indexmap::IndexMap;
use serde::Deserialize;
use yaml_serde::{Mapping, Value};

use crate::{
    Score,
    actuals::Amount,
    inputs::{magnitude, parse},
    score::{DEFAULT_WEIGHTS, normalise, score, yaml_weights},
};

/// Score the supplied totals, without fitting a model or saving a snapshot.
/// With `None` the weights are ending cash 0.4, EBITDA 0.3, revenue 0.2
/// and gross margin 0.1. Custom weights replace them in insertion order.
/// A zero weight disables a line. Each active actual must be finite and nonzero.
pub fn score_forecast(
    predicted: &IndexMap<String, f64>,
    actual: &IndexMap<String, f64>,
    weights: Option<&IndexMap<String, f64>>,
) -> Result<Score, String> {
    let custom;
    let weights = if let Some(weights) = weights {
        let mut selected = Vec::with_capacity(weights.len());
        for (name, &weight) in weights {
            magnitude(weight, "weight")?;
            if weight > 0.0 {
                selected.push((name.as_str(), Amount::Float(weight)));
            }
        }
        custom = normalise(&selected)?;
        &custom[..]
    } else {
        &DEFAULT_WEIGHTS
    };
    score(weights, &|line| {
        let prediction = predicted
            .get(line)
            .ok_or_else(|| format!("missing prediction for {line}"))?;
        let observed = actual
            .get(line)
            .ok_or_else(|| format!("missing actual for {line}"))?;
        Ok((*prediction, *observed))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    predicted: IndexMap<String, Value>,
    actual: IndexMap<String, Value>,
    weights: Option<Mapping>,
}

/// Read `predicted`, `actual` and optional `weights` from YAML.
/// Integer weights are divided by their exact total before rounding.
pub fn score_forecast_from_config(config: &str) -> Result<Score, String> {
    let input: Input = parse(config)?;
    let weights = input
        .weights
        .as_ref()
        .map(|w| yaml_weights(w, None))
        .transpose()?;
    score(weights.as_deref().unwrap_or(&DEFAULT_WEIGHTS), &|line| {
        let read = |values: &IndexMap<String, Value>, label: &str| {
            values
                .get(line)
                .and_then(Value::as_f64)
                .ok_or_else(|| format!("{label} needs a numeric {line}"))
        };
        Ok((
            read(&input.predicted, "predicted")?,
            read(&input.actual, "actual")?,
        ))
    })
}
