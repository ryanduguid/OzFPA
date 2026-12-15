//! Common forecast scoring and the weekly cash comparison.

use std::collections::{BTreeMap, BTreeSet};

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

/// Limit an adjustment to a relative band around the previous value.
/// Pass `0.25` for the Python default. A zero base leaves the new value alone.
pub fn magnitude_cap(old: f64, new: f64, cap: f64) -> f64 {
    if old == 0.0 {
        return new;
    }
    let (mut low, mut high) = (old * (1.0 - cap), old * (1.0 + cap));
    if high < low {
        std::mem::swap(&mut low, &mut high);
    }
    let bounded = if high < new { high } else { new };
    if bounded > low { bounded } else { low }
}

/// Do all of the last `k` errors exceed the threshold in the same direction?
/// The Python defaults are 2 observations and a threshold of 0.
pub fn persistent_miss(errors: &[f64], k: usize, threshold: f64) -> Result<bool, String> {
    if k == 0 {
        return Err("k must be at least one".into());
    }
    let Some(start) = errors.len().checked_sub(k) else {
        return Ok(false);
    };
    let recent = &errors[start..];
    Ok(recent.iter().all(|&x| x > threshold) || recent.iter().all(|&x| x < -threshold))
}

// Preserve Python's compensated additions while validating each observation.
#[derive(Default)]
pub(crate) struct Sum {
    total: f64,
    correction: f64,
}

impl Sum {
    pub(crate) fn add(&mut self, value: f64) {
        let next = self.total + value;
        self.correction += if self.total.abs() >= value.abs() {
            (self.total - next) + value
        } else {
            (value - next) + self.total
        };
        self.total = next;
    }

    pub(crate) fn finish(self) -> f64 {
        if self.correction != 0.0 && self.correction.is_finite() {
            self.total + self.correction
        } else {
            self.total
        }
    }
}

pub(crate) fn sum(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut sum = Sum::default();
    for value in values {
        sum.add(value);
    }
    sum.finish()
}

// Match the reference table's pairwise sum of a contiguous float column.
// Longer columns split on a multiple of 8 before the leaf reduction.
pub(crate) fn forecast_sum(values: &[f64]) -> f64 {
    if values.len() > 128 {
        let (left, right) = values.split_at(values.len() / 16 * 8);
        return forecast_sum(left) + forecast_sum(right);
    }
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

// Keep integer columns exact and follow Python's sum when floats appear.
pub(crate) fn amount_sum(mut rest: impl Iterator<Item = Amount>) -> Amount {
    let mut total = Amount::Integer(0);
    while let Some(value) = rest.next() {
        total = total + value;
        // CPython 3.14 leaves its fast sum loop if an integer exceeds C long
        // (32 bits on Windows) or the running total exceeds Py_ssize_t.
        // Any later floats then use ordinary addition in input order.
        if let (Amount::Integer(n), Amount::Integer(acc)) = (value, total)
            && (std::ffi::c_long::try_from(n).is_err() || isize::try_from(acc).is_err())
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

pub(crate) const DEFAULT_WEIGHTS: [(&str, f64); 4] = [
    ("ending_cash", 0.4),
    ("ebitda", 0.3),
    ("revenue", 0.2),
    ("gross_margin", 0.1),
];

pub(crate) fn yaml_weights<'a>(
    weights: &'a yaml_serde::Mapping,
    names: Option<&BTreeSet<&str>>,
) -> Result<Vec<(&'a str, f64)>, String> {
    let mut selected = Vec::with_capacity(weights.len());
    for (key, value) in weights {
        let line = key.as_str().ok_or("score line names must be text")?;
        let yaml_serde::Value::Number(n) = value else {
            return Err("score weights must be numbers".into());
        };
        let weight = Amount::from(n.clone());
        magnitude(weight.value(), "weight")?;
        if weight.value() > 0.0 {
            if names.is_some_and(|allowed| !allowed.contains(line)) {
                return Err(format!("weighted line {line} missing from score_lines"));
            }
            selected.push((line, weight));
        }
    }
    normalise(&selected)
}

pub(crate) fn active<'a>(
    lines: &'a [String],
    weights: Option<&'a yaml_serde::Mapping>,
) -> Result<Vec<(&'a str, f64)>, String> {
    let mut names: BTreeSet<_> = lines.iter().map(String::as_str).collect();
    if let Some(weights) = weights {
        return yaml_weights(weights, Some(&names));
    }
    let mut selected = Vec::with_capacity(names.len());
    for line in lines {
        if names.remove(line.as_str()) {
            let weight = DEFAULT_WEIGHTS
                .iter()
                .find(|(name, _)| name == line)
                .map_or(1.0, |&(_, weight)| weight);
            selected.push((line.as_str(), Amount::Float(weight)));
        }
    }
    normalise(&selected)
}

pub(crate) fn normalise<'a>(selected: &[(&'a str, Amount)]) -> Result<Vec<(&'a str, f64)>, String> {
    let total = amount_sum(selected.iter().map(|(_, weight)| *weight));
    if !total.value().is_finite() || total.value() <= 0.0 {
        return Err("score weights must have a finite positive total".into());
    }
    let mut active = Vec::with_capacity(selected.len());
    for &(line, weight) in selected {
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

// Forecast first, then the observation on the same basis.
type LineValues = Result<(f64, f64), String>;

fn pair(line: &str, w: &Week, a: &Actual) -> LineValues {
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

fn totals(line: &str, path: &[Week], actual: &[&Actual]) -> LineValues {
    let last = path.len() - 1;
    if last == 0 || line == "ending_cash" {
        return pair(line, &path[last], actual[last]);
    }
    let mut forecast = Vec::with_capacity(path.len());
    let mut observed = Sum::default();
    for (week, row) in path.iter().zip(actual) {
        let (f, a) = pair(line, week, row)?;
        forecast.push(f);
        observed.add(a);
    }
    Ok((forecast_sum(&forecast), observed.finish()))
}

pub(crate) fn check_actual(line: &str, observed: f64) -> Result<(), String> {
    if observed == 0.0 || !observed.is_finite() {
        return Err(format!("{line} needs a finite, nonzero actual"));
    }
    Ok(())
}

pub(crate) fn score(
    weights: &[(&str, f64)],
    values: &dyn Fn(&str) -> LineValues,
) -> Result<Score, String> {
    let mut per_line = BTreeMap::new();
    let mut actual_signs = BTreeMap::new();
    let mut terms = Sum::default();
    for &(line, weight) in weights {
        let (predicted, observed) = values(line)?;
        check_actual(line, observed)?;
        let error = (predicted - observed) / observed.abs();
        if !error.is_finite() {
            return Err(format!("non-finite scoring error for {line}"));
        }
        per_line.insert(line.into(), error);
        actual_signs.insert(line.into(), if observed > 0.0 { 1 } else { -1 });
        terms.add(weight * error.abs());
    }
    let fitness = terms.finish();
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
    let weights = active(&input.score_lines, input.weights.as_ref())?;
    let path = input.forecast.project(&Scenario::default())?;
    let actual: Vec<_> = input.actuals_by_week.values().collect();
    let mut per_week = BTreeMap::new();
    for i in 0..actual.len() {
        let row = score(&weights, &|line| totals(line, &path[i..=i], &actual[i..=i]))
            .map_err(|e| format!("week {}: {e}", i + 1))?;
        per_week.insert(i + 1, row);
    }
    let overall = score(&weights, &|line| {
        totals(line, &path[..actual.len()], &actual)
    })
    .map_err(|e| format!("combined period: {e}"))?;
    Ok(WeeklyScore {
        as_at,
        per_week,
        overall,
    })
}
