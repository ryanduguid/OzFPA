//! Score the original weekly path against reconciled actual cash movements.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::Week;
use crate::actuals::{Actual as Cash, Amount, reconcile};
use crate::inputs::{Config, Scenario, magnitude, parse};

#[derive(Deserialize)]
struct Actual {
    #[serde(flatten)]
    cash: Cash,
    net_cash: Option<f64>,
    headroom: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    forecast: Config,
    actuals_by_week: BTreeMap<String, Actual>,
    #[serde(default = "default_lines")]
    score_lines: Vec<String>,
    weights: Option<yaml_serde::Mapping>,
}

fn default_lines() -> Vec<String> {
    ["ending_cash", "receipts", "disbursements"]
        .map(String::from)
        .into()
}

/// Signed relative errors and their weighted mean absolute value. Lower is better.
#[derive(Debug, Serialize)]
pub struct Score {
    pub fitness: f64,
    pub per_line: BTreeMap<String, f64>,
    pub weights: BTreeMap<String, f64>,
    pub actual_signs: BTreeMap<String, i8>,
}

/// Individual weekly scores and one score for the combined closed period.
#[derive(Debug, Serialize)]
pub struct WeeklyScore {
    pub as_at: NaiveDate,
    pub per_week: BTreeMap<usize, Score>,
    pub overall: Score,
}

// Preserve Python's compensated additions for actual totals, weights and fitness.
fn sum(values: impl IntoIterator<Item = f64>) -> f64 {
    let (mut total, mut correction) = (0.0_f64, 0.0);
    for value in values {
        let next = total + value;
        correction += if total.abs() >= value.abs() {
            (total - next) + value
        } else {
            (value - next) + total
        };
        total = next;
    }
    if correction != 0.0 && correction.is_finite() {
        total + correction
    } else {
        total
    }
}

// The forecast table sums a contiguous column in groups of 8. The weekly
// horizon is at most 52, so it never needs a second level of reduction.
fn forecast_sum(values: &[f64]) -> f64 {
    let (groups, remainder) = values.as_chunks::<8>();
    let Some((&first, rest)) = groups.split_first() else {
        return values.iter().sum();
    };
    let mut s = first;
    for group in rest {
        for (subtotal, value) in s.iter_mut().zip(group) {
            *subtotal += value;
        }
    }
    let left = (s[0] + s[1]) + (s[2] + s[3]);
    let right = (s[4] + s[5]) + (s[6] + s[7]);
    remainder.iter().fold(left + right, |acc, x| acc + x)
}

// Divide positive integer weights before rounding, as Python does. For
// larger totals, form the 53 significant bits by binary long division.
// The doubled remainder distinguishes a tie from either side of halfway.
fn integer_share(mut n: i128, total: i128) -> f64 {
    if total <= 1 << 53 {
        return n as f64 / total as f64;
    }
    let mut bits = 0_u64;
    let mut scale = 2.0;
    while bits < 1 << 52 {
        bits = 2 * bits + (n / total) as u64;
        n = 2 * (n % total);
        scale *= 0.5;
    }
    if n > total || (n == total && bits & 1 == 1) {
        bits += 1;
    }
    bits as f64 * scale
}

fn weight_total(selected: &[(&str, Amount)]) -> Amount {
    let mut total = Amount::Integer(0);
    let mut rest = selected.iter().map(|(_, w)| *w);
    while let Some(weight) = rest.next() {
        total = total + weight;
        // CPython 3.14 leaves its fast sum loop if an integer exceeds C long
        // (32 bits on Windows) or the running total exceeds Py_ssize_t.
        // Any later floats then use ordinary addition in input order.
        if let (Amount::Integer(n), Amount::Integer(acc)) = (weight, total)
            && (n > std::ffi::c_long::MAX as i128 || acc > isize::MAX as i128)
        {
            return rest.fold(total, std::ops::Add::add);
        }
        if let Amount::Float(first) = total {
            // Python starts compensated summation after adding the first float.
            return Amount::Float(sum(std::iter::once(first).chain(rest.map(Amount::value))));
        }
    }
    total
}

impl Input {
    fn active(&self) -> Result<Vec<(&str, f64)>, String> {
        let mut selected = Vec::new();
        if let Some(weights) = &self.weights {
            for (key, value) in weights {
                let line = key.as_str().ok_or("score line names must be text")?;
                let yaml_serde::Value::Number(n) = value else {
                    return Err("score weights must be numbers".into());
                };
                let weight = Amount::from(n.clone());
                magnitude(weight.value(), "weight")?;
                if weight.value() > 0.0 {
                    if !self.score_lines.iter().any(|s| s == line) {
                        return Err(format!("weighted line {line} missing from score_lines"));
                    }
                    selected.push((line, weight));
                }
            }
        } else {
            for line in &self.score_lines {
                if !selected.iter().any(|(key, _)| *key == line) {
                    selected.push((
                        line.as_str(),
                        Amount::Float(if line == "ending_cash" { 0.4 } else { 1.0 }),
                    ));
                }
            }
        }
        let total = weight_total(&selected);
        if !total.value().is_finite() || total.value() <= 0.0 {
            return Err("score weights must have a finite positive total".into());
        }
        let mut active = Vec::with_capacity(selected.len());
        for (line, weight) in selected {
            let share = match (weight, total) {
                (Amount::Integer(n), Amount::Integer(d)) => integer_share(n, d),
                _ => weight.value() / total.value(),
            };
            if share == 0.0 {
                return Err("a positive weight rounded to zero".into());
            }
            active.push((line, share));
        }
        Ok(active)
    }
}

fn pair(line: &str, w: &Week, a: &Actual) -> Result<(f64, f64), String> {
    match line {
        "ending_cash" => Ok((w.ending_cash, a.cash.ending_cash.value())),
        "receipts" => Ok((w.receipts, a.cash.receipts.value())),
        "disbursements" => Ok((w.disbursements, a.cash.disbursements.value())),
        "net_cash" => Ok((w.net_cash, a.net_cash.ok_or("missing actual net_cash")?)),
        "headroom" => Ok((
            w.headroom.ok_or("forecast has no facility")?,
            a.headroom.ok_or("missing actual headroom")?,
        )),
        _ => Err(format!("unknown weekly line {line}")),
    }
}

fn totals(line: &str, path: &[Week], actual: &[&Actual]) -> Result<(f64, f64), String> {
    let last = path.len() - 1;
    if last == 0 || line == "ending_cash" {
        return pair(line, &path[last], actual[last]);
    }
    let mut forecast = Vec::with_capacity(path.len());
    let mut observed = Vec::with_capacity(path.len());
    for (week, row) in path.iter().zip(actual) {
        let (f, a) = pair(line, week, row)?;
        forecast.push(f);
        observed.push(a);
    }
    Ok((forecast_sum(&forecast), sum(observed)))
}

fn score(path: &[Week], actual: &[&Actual], weights: &[(&str, f64)]) -> Result<Score, String> {
    let mut per_line = BTreeMap::new();
    let mut actual_signs = BTreeMap::new();
    let mut terms = Vec::with_capacity(weights.len());
    for &(line, weight) in weights {
        let (predicted, observed) = totals(line, path, actual)?;
        if observed == 0.0 || !observed.is_finite() {
            return Err(format!("{line} needs a finite, nonzero actual"));
        }
        let error = (predicted - observed) / observed.abs();
        if !error.is_finite() {
            return Err(format!("non-finite scoring error for {line}"));
        }
        per_line.insert(line.into(), error);
        actual_signs.insert(line.into(), if observed > 0.0 { 1 } else { -1 });
        terms.push(weight * error.abs());
    }
    let fitness = sum(terms);
    if !fitness.is_finite() {
        return Err("non-finite overall score".into());
    }
    Ok(Score {
        fitness,
        per_line,
        weights: weights.iter().map(|&(line, w)| (line.into(), w)).collect(),
        actual_signs,
    })
}

/// Score each consecutive closed week and the whole period. Weighted lines
/// require nonzero observations. No partial score is returned on error.
pub fn weekly_actuals_score(config: &str) -> Result<WeeklyScore, String> {
    let input: Input = parse(config)?;
    input.forecast.validate()?;
    let cash = input
        .actuals_by_week
        .iter()
        .map(|(label, row)| (label, &row.cash));
    let (as_at, _) = reconcile(&input.forecast, cash)?;
    let weights = input.active()?;
    let path = input.forecast.project(&Scenario::default())?;
    let actual: Vec<_> = input.actuals_by_week.values().collect();
    let mut per_week = BTreeMap::new();
    for i in 0..actual.len() {
        let row = score(&path[i..=i], &actual[i..=i], &weights)
            .map_err(|e| format!("week {}: {e}", i + 1))?;
        per_week.insert(i + 1, row);
    }
    let overall = score(&path[..actual.len()], &actual, &weights)
        .map_err(|e| format!("combined period: {e}"))?;
    Ok(WeeklyScore {
        as_at,
        per_week,
        overall,
    })
}
