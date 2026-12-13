//! Recover checked historical amounts from scored snapshots.

use indexmap::IndexMap;

use crate::{
    python_text::quote,
    workspace_learning::{SavedSnapshot, saved_record},
    xero_csv::quoted_list,
};

const MIN_RECOVERY_DIVISOR: f64 = 1e-8;

/// Recover the scored actuals from a saved forecast snapshot in YAML or JSON.
///
/// Historical scores without actual signs are usable only when no second
/// negative actual fits. An unscored snapshot returns an empty map.
///
/// # Errors
///
/// Returns an error for invalid snapshots, missing operands or ambiguous recovery.
pub fn recover_snapshot_actuals(contents: &str) -> Result<IndexMap<String, f64>, String> {
    let snapshot: SavedSnapshot = saved_record(contents)?;
    recover_saved_actuals(&snapshot)
}

fn recover_line(
    line: &str,
    predicted: f64,
    error: f64,
    sign: i8,
    unsigned: bool,
) -> Result<Option<f64>, String> {
    let divisor = 1.0 + f64::from(sign) * error;
    let actual = predicted / divisor;
    if !actual.is_finite() {
        return Err(format!(
            "recovered actual {} must have finite operands and result",
            quote(line)
        ));
    }
    if divisor.abs() < MIN_RECOVERY_DIVISOR {
        return Err(format!(
            "cannot recover actual {}: the forecast is too small relative to the actual for its stored error to fix it",
            quote(line)
        ));
    }
    let ambiguous = if unsigned {
        (predicted > 0.0 && error > 1.0)
            || (predicted < 0.0 && error < 1.0 && error != 0.0)
            || error == 1.0
    } else {
        actual == 0.0 || (actual > 0.0) != (sign > 0)
    };
    Ok((!ambiguous).then_some(actual))
}

pub(super) fn recover_saved_actuals(
    snapshot: &SavedSnapshot,
) -> Result<IndexMap<String, f64>, String> {
    let Some(score) = &snapshot.score else {
        return Ok(IndexMap::new());
    };
    let signs = &score.actual_signs;
    let sign = |line: &str| match signs {
        Some(signs) => signs.get(line).copied(),
        None => Some(1),
    };
    let missing: Vec<_> = score
        .per_line
        .iter()
        .filter_map(|(line, error)| {
            (!snapshot.predicted.contains_key(line)
                || sign(line).is_none_or(|s| error.0 == -f64::from(s)))
            .then_some(line.as_str())
        })
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "cannot recover actuals for lines: {}",
            quoted_list(missing)
        ));
    }
    let mut actuals = IndexMap::with_capacity(score.per_line.len());
    let mut refused = Vec::new();
    for (line, error) in &score.per_line {
        let error = error.0;
        let predicted = snapshot.predicted[line].0;
        let sign = sign(line).expect("all scored lines were checked");
        match recover_line(line, predicted, error, sign, signs.is_none())? {
            Some(value) => {
                actuals.insert(line.clone(), value);
            }
            None => refused.push(line.as_str()),
        }
    }
    if !refused.is_empty() {
        let reason = if signs.is_none() {
            "the score records no actual signs and each also fits a different negative actual; rescore the snapshot"
        } else {
            "the recovered value does not have the recorded sign"
        };
        return Err(format!(
            "cannot recover actuals for lines {}: {reason}",
            quoted_list(refused)
        ));
    }
    Ok(actuals)
}
