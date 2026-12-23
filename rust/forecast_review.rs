use std::collections::{BTreeMap, BTreeSet};

use bigdecimal::ToPrimitive;
use jiff::ToSpan;
use num_bigint::BigInt;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::{depreciation_json as json, monthly::month_start};

const TOLERANCE: f64 = 0.005;
const ROLL_FORWARD: [&str; 2] = ["ending_cash", "change_in_cash"];

#[derive(Clone, Copy)]
struct Identity {
    column: &'static str,
    terms: &'static [(&'static str, bool)],
}

impl Identity {
    fn columns(&self) -> impl Iterator<Item = &'static str> {
        std::iter::once(self.column).chain(self.terms.iter().map(|&(name, _)| name))
    }
}

// A true term is subtracted. Apply each term in the order used in the forecast.
const IDENTITIES: [Identity; 7] = [
    Identity {
        column: "gross_profit",
        terms: &[("revenue", false), ("cogs", true)],
    },
    Identity {
        column: "ebitda",
        terms: &[("gross_profit", false), ("opex", true)],
    },
    Identity {
        column: "pretax_income",
        terms: &[("ebitda", false), ("da", true), ("interest", true)],
    },
    Identity {
        column: "net_income",
        terms: &[("pretax_income", false), ("tax", true)],
    },
    Identity {
        column: "operating_cash_flow",
        terms: &[
            ("net_income", false),
            ("da", false),
            ("wc_cash_impact", false),
        ],
    },
    Identity {
        column: "free_cash_flow",
        terms: &[("operating_cash_flow", false), ("capex", true)],
    },
    Identity {
        column: "change_in_cash",
        terms: &[("free_cash_flow", false), ("principal", true)],
    },
];
const EBITDA_WITH_DEBTS: &[(&str, bool)] =
    &[("gross_profit", false), ("opex", true), ("bad_debts", true)];
const CASH_WITH_TAX: &[(&str, bool)] = &[
    ("net_income", false),
    ("da", false),
    ("wc_cash_impact", false),
    ("tax", false),
    ("tax_paid", true),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewConfig<'a> {
    start_month: String,
    horizon_months: u32,
    #[serde(borrow)]
    opening_cash: &'a RawValue,
    #[serde(default)]
    income_tax: bool,
    #[serde(default)]
    bad_debts: bool,
    #[serde(borrow)]
    forecast: Frame<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Frame<'a> {
    pub monthly_index: bool,
    pub index: Vec<String>,
    pub columns: Vec<String>,
    #[serde(borrow)]
    pub rows: Vec<Vec<&'a RawValue>>,
}

/// Whether a control failed or its inputs made the control unavailable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ForecastReviewStatus {
    Fail,
    NotRun,
}

/// One failed or unavailable test of a saved forecast.
#[derive(Debug, Serialize)]
pub struct ForecastFinding {
    pub code: String,
    pub status: ForecastReviewStatus,
    pub period: Option<String>,
    #[serde(serialize_with = "optional_float")]
    pub observed: Option<f64>,
    #[serde(serialize_with = "optional_float")]
    pub expected: Option<f64>,
    pub message: String,
}

/// A clean forecast has no findings. Failed controls set the overall flag.
#[derive(Debug, Serialize)]
pub struct ForecastReview {
    pub findings: Vec<ForecastFinding>,
    pub failed: bool,
}

fn optional_float<S: Serializer>(amount: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error> {
    match amount {
        Some(amount) => json::forecast_float(amount, serializer),
        None => serializer.serialize_none(),
    }
}

impl ForecastFinding {
    fn new(
        code: &str,
        status: ForecastReviewStatus,
        period: Option<&str>,
        message: String,
    ) -> Self {
        Self {
            code: code.into(),
            status,
            period: period.map(str::to_owned),
            observed: None,
            expected: None,
            message,
        }
    }

    fn mismatch(code: &str, period: &str, observed: f64, expected: f64, message: String) -> Self {
        Self {
            observed: Some(observed),
            expected: Some(expected),
            ..Self::new(code, ForecastReviewStatus::Fail, Some(period), message)
        }
    }
}

#[derive(Clone)]
pub(super) enum Number {
    Integer(BigInt),
    Float(f64),
}

impl Number {
    pub(super) fn parse(raw: &RawValue) -> Option<Self> {
        let number = match json::kind(Some(raw)) {
            "int" => Self::Integer(raw.get().parse().ok()?),
            "float" => Self::Float(raw.get().parse().ok()?),
            _ => return None,
        };
        number.finite().map(|_| number)
    }

    pub(super) fn finite(&self) -> Option<f64> {
        let number = match self {
            Self::Integer(value) => value.to_f64()?,
            Self::Float(value) => *value,
        };
        number.is_finite().then_some(number)
    }

    fn combine(self, right: &Self, subtract: bool) -> Option<Self> {
        if let (Self::Integer(left), Self::Integer(right)) = (&self, right) {
            return Some(Self::Integer(if subtract {
                left - right
            } else {
                left + right
            }));
        }
        let left = self.finite()?;
        let right = right.finite()?;
        Some(Self::Float(if subtract {
            left - right
        } else {
            left + right
        }))
    }
}

/// Review a saved monthly forecast from a JSON object.
///
/// The ordered table uses explicit columns, periods and rows so lost columns
/// and repeated labels remain visible to the controls.
pub fn review_forecast(config: &str) -> Result<ForecastReview, String> {
    let text = json::legacy_constants(config);
    let input: ReviewConfig<'_> =
        serde_json::from_str(&text).map_err(|error| format!("forecast review: {error}"))?;
    let expected = configured_months(&input)?;
    let opening_cash = Number::parse(input.opening_cash).ok_or("opening_cash must be finite")?;
    let frame = &input.forecast;
    if frame.rows.len() != frame.index.len()
        || frame
            .rows
            .iter()
            .any(|row| row.len() != frame.columns.len())
    {
        return Err("the forecast rows must match the index and columns".into());
    }
    let index_problems = index_problems(frame, &expected);
    let mut findings = Vec::new();
    if !index_problems.is_empty() {
        findings.push(ForecastFinding::new(
            "FR-INDEX",
            ForecastReviewStatus::Fail,
            None,
            index_problems.join("; "),
        ));
    }
    let mut identities = IDENTITIES;
    if input.bad_debts {
        identities[1].terms = EBITDA_WITH_DEBTS;
    }
    if input.income_tax {
        identities[4].terms = CASH_WITH_TAX;
    }
    let mut positions = checked_columns(&identities, &frame.columns, &mut findings);
    let data = checked_rows(frame, &mut positions, &mut findings);
    for identity in identities {
        check_identity(identity, &positions, &frame.index, &data, &mut findings);
    }
    check_roll_forward(
        index_problems.is_empty(),
        &positions,
        &frame.index,
        &data,
        &opening_cash,
        &mut findings,
    );
    let failed = findings
        .iter()
        .any(|finding| finding.status == ForecastReviewStatus::Fail);
    Ok(ForecastReview { findings, failed })
}

fn checked_rows(
    frame: &Frame<'_>,
    positions: &mut BTreeMap<&'static str, usize>,
    findings: &mut Vec<ForecastFinding>,
) -> Vec<Vec<Option<Number>>> {
    // Keep only the columns used by the controls, in reporting order.
    let mut selected = Vec::with_capacity(positions.len());
    for (slot, (&column, position)) in positions.iter_mut().enumerate() {
        selected.push((column, *position));
        *position = slot;
    }
    let mut data = Vec::with_capacity(frame.rows.len());
    for (period, row) in frame.index.iter().zip(&frame.rows) {
        let mut values = Vec::with_capacity(selected.len());
        for &(column, source) in &selected {
            let value = Number::parse(row[source]);
            if value.is_none() {
                findings.push(ForecastFinding::new(
                    "FR-NON-FINITE",
                    ForecastReviewStatus::Fail,
                    Some(period),
                    format!("{column} is not a finite number in {period}"),
                ));
            }
            values.push(value);
        }
        data.push(values);
    }
    data
}

fn configured_months(input: &ReviewConfig<'_>) -> Result<Vec<String>, String> {
    let start = month_start(&input.start_month)?;
    if !(1..=120).contains(&input.horizon_months) {
        return Err("horizon_months must be between 1 and 120".into());
    }
    (0..input.horizon_months)
        .map(|offset| {
            start
                .checked_add(i64::from(offset).months())
                .ok()
                .filter(|date| (1..=9999).contains(&date.year()))
                .map(|date| format!("{:04}-{:02}", date.year(), date.month()))
                .ok_or_else(|| {
                    "the configured forecast months are outside the supported range".into()
                })
        })
        .collect()
}

fn index_problems(frame: &Frame<'_>, expected: &[String]) -> Vec<String> {
    if !frame.monthly_index || frame.index.iter().any(|month| month_start(month).is_err()) {
        return vec!["the index is not a monthly PeriodIndex".into()];
    }
    let mut problems = Vec::new();
    let mut seen = BTreeSet::new();
    let mut repeated = BTreeSet::new();
    for month in &frame.index {
        if !seen.insert(month) && repeated.insert(month) {
            problems.push(format!("duplicate month {month}"));
        }
    }
    for month in expected {
        if !seen.contains(month) {
            problems.push(format!("missing month {month}"));
        }
    }
    if let Some(first) = frame.index.first().filter(|first| *first != &expected[0]) {
        problems.push(format!(
            "the forecast starts at {first}, not the configured start {}",
            expected[0]
        ));
    }
    if frame.index.len() != expected.len() {
        problems.push(format!(
            "the forecast has {} months, not the configured length {}",
            frame.index.len(),
            expected.len()
        ));
    }
    if problems.is_empty() && frame.index != expected {
        problems.push("the months are not in calendar order".into());
    }
    problems
}

fn checked_columns(
    identities: &[Identity],
    columns: &[String],
    findings: &mut Vec<ForecastFinding>,
) -> BTreeMap<&'static str, usize> {
    let needed: BTreeSet<_> = identities
        .iter()
        .flat_map(Identity::columns)
        .chain(ROLL_FORWARD)
        .collect();
    let mut locations = BTreeMap::new();
    let mut duplicate = BTreeSet::new();
    for (index, column) in columns.iter().enumerate() {
        if let Some(&needed) = needed.get(column.as_str())
            && locations.insert(needed, index).is_some()
        {
            duplicate.insert(needed);
        }
    }
    let missing: Vec<_> = needed
        .into_iter()
        .filter(|name| !locations.contains_key(name))
        .collect();
    for (kind, code, names) in [
        ("missing", "FR-MISSING-COLUMN", missing),
        (
            "duplicate",
            "FR-DUPLICATE-COLUMN",
            duplicate.iter().copied().collect(),
        ),
    ] {
        if !names.is_empty() {
            findings.push(ForecastFinding::new(
                code,
                ForecastReviewStatus::Fail,
                None,
                format!("{kind} columns: {}", names.join(", ")),
            ));
        }
    }
    locations.retain(|name, _| !duplicate.contains(name));
    locations
}

#[path = "forecast_review_checks.rs"]
mod checks;
use checks::{check_identity, check_roll_forward};

#[cfg(test)]
#[path = "forecast_review_tests.rs"]
mod tests;
