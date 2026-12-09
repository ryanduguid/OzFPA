use std::collections::{BTreeMap, BTreeSet};

use bigdecimal::ToPrimitive;
use chrono::{Datelike, Months};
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

fn configured_months(input: &ReviewConfig<'_>) -> Result<Vec<String>, String> {
    let start = month_start(&input.start_month)?;
    if !(1..=120).contains(&input.horizon_months) {
        return Err("horizon_months must be between 1 and 120".into());
    }
    (0..input.horizon_months)
        .map(|offset| {
            start
                .checked_add_months(Months::new(offset))
                .filter(|date| (1..=9999).contains(&date.year()))
                .map(|date| date.format("%Y-%m").to_string())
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
        .flat_map(|identity| {
            [identity.column]
                .into_iter()
                .chain(identity.terms.iter().map(|&(name, _)| name))
        })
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

fn check_identity(
    identity: Identity,
    positions: &BTreeMap<&str, usize>,
    periods: &[String],
    data: &[Vec<Option<Number>>],
    findings: &mut Vec<ForecastFinding>,
) {
    let column = identity.column;
    let code = format!(
        "FR-IDENTITY-{}",
        column.to_ascii_uppercase().replace('_', "-")
    );
    let names: Vec<_> = [column]
        .into_iter()
        .chain(identity.terms.iter().map(|&(name, _)| name))
        .collect();
    let Some(indices): Option<Vec<_>> = names
        .iter()
        .map(|name| positions.get(name).copied())
        .collect()
    else {
        findings.push(ForecastFinding::new(
            &code,
            ForecastReviewStatus::NotRun,
            None,
            format!(
                "{column} cannot be checked without one column each for {}",
                names.join(", ")
            ),
        ));
        return;
    };
    for (period, row) in periods.iter().zip(data) {
        let invalid: Vec<_> = names
            .iter()
            .zip(&indices)
            .filter_map(|(&name, &index)| row[index].is_none().then_some(name))
            .collect();
        if !invalid.is_empty() {
            findings.push(ForecastFinding::new(
                &code,
                ForecastReviewStatus::NotRun,
                Some(period),
                format!(
                    "{column} cannot be checked in {period}; not a finite number: {}",
                    invalid.join(", ")
                ),
            ));
            continue;
        }
        let observed = row[indices[0]]
            .as_ref()
            .and_then(Number::finite)
            .expect("validated observed value");
        let mut operands = indices[1..]
            .iter()
            .map(|&index| row[index].as_ref().expect("validated input"));
        let first = operands.next().expect("identity has an input").clone();
        let expected = operands
            .zip(&identity.terms[1..])
            .try_fold(first, |running, (value, &(_, subtract))| {
                running.combine(value, subtract)
            })
            .and_then(|value| value.finite());
        match expected {
            None => findings.push(ForecastFinding::new(
                &code,
                ForecastReviewStatus::NotRun,
                Some(period),
                format!("{column} cannot be checked in {period}; its inputs' arithmetic overflows"),
            )),
            Some(expected) if (observed - expected).abs() > TOLERANCE => {
                findings.push(ForecastFinding::mismatch(
                    &code,
                    period,
                    observed,
                    expected,
                    format!(
                        "{column} is {} in {period}; its inputs give {}",
                        dollars(observed),
                        dollars(expected)
                    ),
                ))
            }
            Some(_) => {}
        }
    }
}

fn check_roll_forward(
    ordered: bool,
    positions: &BTreeMap<&str, usize>,
    periods: &[String],
    data: &[Vec<Option<Number>>],
    opening_cash: &Number,
    findings: &mut Vec<ForecastFinding>,
) {
    let code = "FR-CASH-ROLLFORWARD";
    let (Some(&closing), Some(&change)) = (
        positions.get(ROLL_FORWARD[0]),
        positions.get(ROLL_FORWARD[1]),
    ) else {
        missing_roll_forward(findings);
        return;
    };
    if !ordered {
        missing_roll_forward(findings);
        return;
    }
    let mut previous = Some(opening_cash);
    for (period, row) in periods.iter().zip(data) {
        let observed = row[closing].as_ref();
        let change = row[change].as_ref();
        match (previous, observed, change) {
            (Some(previous), Some(observed), Some(change)) => {
                let result = previous.clone().combine(change, false)
                    .and_then(|value| value.finite());
                let observed = observed.finite().expect("validated closing cash");
                match result {
                    None => findings.push(ForecastFinding::new(
                        code, ForecastReviewStatus::NotRun, Some(period),
                        format!("the cash roll-forward cannot be checked in {period}: opening cash plus the month's change overflows"),
                    )),
                    Some(expected) if (observed - expected).abs() > TOLERANCE => {
                        findings.push(ForecastFinding::mismatch(
                            code, period, observed, expected,
                            format!("closing cash is {} in {period}; opening cash plus the month's change gives {}", dollars(observed), dollars(expected)),
                        ));
                    }
                    Some(_) => {}
                }
            }
            _ => findings.push(ForecastFinding::new(
                code, ForecastReviewStatus::NotRun, Some(period),
                format!("the cash roll-forward cannot be checked in {period}: opening cash, closing cash or the month's change is not a finite number"),
            )),
        }
        previous = observed;
    }
}

fn missing_roll_forward(findings: &mut Vec<ForecastFinding>) {
    findings.push(ForecastFinding::new(
        "FR-CASH-ROLLFORWARD", ForecastReviewStatus::NotRun, None,
        "the cash roll-forward needs an ordered monthly index and one column each for ending_cash and change_in_cash".into(),
    ));
}

fn dollars(amount: f64) -> String {
    let fixed = format!("{:.2}", amount.abs());
    let (integer, fraction) = fixed.split_once('.').expect("two decimal places");
    let mut result = String::with_capacity(fixed.len() + integer.len() / 3 + 1);
    if amount.is_sign_negative() {
        result.push('-');
    }
    for (index, digit) in integer.chars().enumerate() {
        if index != 0 && (integer.len() - index).is_multiple_of(3) {
            result.push(',');
        }
        result.push(digit);
    }
    result.push('.');
    result.push_str(fraction);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const SAMPLE: &str = include_str!("forecast-review.json");

    fn sample() -> Value {
        serde_json::from_str(SAMPLE).unwrap()
    }

    #[test]
    fn checks_optional_columns_interleaved_with_unrelated_data() {
        let mut input = sample();
        input["bad_debts"] = true.into();
        input["income_tax"] = true.into();
        let frame = &mut input["forecast"];
        let columns = frame["columns"].as_array_mut().unwrap();
        columns.insert(0, "tax_paid".into());
        columns.insert(4, "comment".into());
        columns.push("bad_debts".into());
        let row = frame["rows"][0].as_array_mut().unwrap();
        row.insert(0, 10.into());
        row.insert(4, "reviewed".into());
        row.push(3.into());
        let report = review_forecast(&input.to_string()).unwrap();
        assert!(report.failed);
        assert_eq!(report.findings.len(), 1);
        let finding = &report.findings[0];
        assert_eq!(finding.code, "FR-IDENTITY-EBITDA");
        assert_eq!(finding.expected, Some(47.0));
        assert_eq!(finding.observed, Some(50.0));
    }

    #[test]
    fn reports_invalid_cells_in_column_name_order_and_keeps_independent_checks() {
        let mut input = sample();
        let row = &mut input["forecast"]["rows"][0];
        row[0] = Value::Null;
        row[1] = false.into();
        row[16] = (-1234).into();
        let report = review_forecast(&input.to_string()).unwrap();
        assert!(report.failed);
        let findings = serde_json::to_value(report.findings).unwrap();
        assert_eq!(findings.as_array().unwrap().len(), 4);
        assert_eq!(
            findings[0]["message"],
            "cogs is not a finite number in 2026-01"
        );
        assert_eq!(
            findings[1]["message"],
            "revenue is not a finite number in 2026-01"
        );
        assert_eq!(findings[2]["status"], "NOT_RUN");
        assert!(findings[2]["observed"].is_null());
        assert!(
            findings[2]["message"]
                .as_str()
                .unwrap()
                .ends_with("revenue, cogs")
        );
        assert_eq!(findings[3]["code"], "FR-CASH-ROLLFORWARD");
        assert_eq!(findings[3]["expected"], 122.0);
        assert!(
            findings[3]["message"]
                .as_str()
                .unwrap()
                .contains("-1,234.00")
        );
    }

    #[test]
    fn invalid_months_stop_the_cash_check() {
        for (monthly, horizon, months, problem) in [
            (
                false,
                1,
                vec!["2026-01"],
                "the index is not a monthly PeriodIndex",
            ),
            (
                true,
                1,
                vec!["2026-02", "2026-02"],
                concat!(
                    "duplicate month 2026-02; missing month 2026-01; ",
                    "the forecast starts at 2026-02, not the configured start 2026-01; ",
                    "the forecast has 2 months, not the configured length 1"
                ),
            ),
            (
                true,
                3,
                vec!["2026-01", "2026-03", "2026-02"],
                "the months are not in calendar order",
            ),
        ] {
            let mut input = sample();
            input["horizon_months"] = horizon.into();
            let frame = &mut input["forecast"];
            frame["monthly_index"] = monthly.into();
            frame["rows"] = vec![frame["rows"][0].clone(); months.len()].into();
            frame["index"] = json!(months);
            let report = review_forecast(&input.to_string()).unwrap();
            assert!(report.failed);
            assert_eq!(report.findings.len(), 2);
            assert_eq!(report.findings[0].message, problem);
            assert_eq!(report.findings[1].code, "FR-CASH-ROLLFORWARD");
            assert_eq!(report.findings[1].status, ForecastReviewStatus::NotRun);
        }
    }

    #[test]
    fn refuses_invalid_shapes_and_unrepresentable_months_before_review() {
        let mut input = sample();
        input["horizon_months"] = 121.into();
        assert!(
            review_forecast(&input.to_string())
                .unwrap_err()
                .contains("between 1 and 120")
        );
        input["horizon_months"] = 2.into();
        input["start_month"] = "9999-12".into();
        assert!(
            review_forecast(&input.to_string())
                .unwrap_err()
                .contains("outside the supported range")
        );
        input["start_month"] = "2026-01".into();
        input["forecast"]["rows"] = json!([[]]);
        assert!(
            review_forecast(&input.to_string())
                .unwrap_err()
                .contains("index and columns")
        );
    }

    #[test]
    fn arithmetic_overflow_and_missing_cash_leave_controls_unavailable() {
        let mut input = sample();
        input["opening_cash"] = json!(1e308);
        let row = &mut input["forecast"]["rows"][0];
        row[0] = json!(1e308);
        row[1] = json!(-1e308);
        row[15] = json!(1e308);
        let report = review_forecast(&input.to_string()).unwrap();
        let unavailable: Vec<_> = report
            .findings
            .iter()
            .filter(|f| f.status == ForecastReviewStatus::NotRun)
            .map(|f| f.code.as_str())
            .collect();
        assert_eq!(
            unavailable,
            ["FR-IDENTITY-GROSS-PROFIT", "FR-CASH-ROLLFORWARD"]
        );

        input["forecast"]["rows"][0][16] = Value::Null;
        let report = review_forecast(&input.to_string()).unwrap();
        let cash = report.findings.last().unwrap();
        assert_eq!(cash.code, "FR-CASH-ROLLFORWARD");
        assert_eq!(cash.status, ForecastReviewStatus::NotRun);
        assert!(cash.message.ends_with("is not a finite number"));
    }

    #[test]
    fn checks_a_clean_frame_and_reports_missing_tax_cash() {
        let clean = review_forecast(SAMPLE).unwrap();
        assert!(!clean.failed && clean.findings.is_empty());

        let with_provision = SAMPLE.replacen('{', r#"{"income_tax":true,"#, 1);
        let report = review_forecast(&with_provision).unwrap();
        assert!(report.failed);
        assert_eq!(report.findings.len(), 2);
        assert_eq!(report.findings[0].code, "FR-MISSING-COLUMN");
        assert!(report.findings[0].message.contains("tax_paid"));
        assert_eq!(report.findings[1].code, "FR-IDENTITY-OPERATING-CASH-FLOW");
        assert_eq!(report.findings[1].status, ForecastReviewStatus::NotRun);
    }

    #[test]
    fn preserves_integer_arithmetic_until_the_binary64_comparison() {
        let revenue = "100000000000000000000000000000000000001";
        let goods = "100000000000000000000000000000000000000";
        let frame = SAMPLE.replace("100.0, 40.0, 60.0", &format!("{revenue}, {goods}, 60.0"));
        let report = review_forecast(&frame).unwrap();
        assert!(report.failed);
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].code, "FR-IDENTITY-GROSS-PROFIT");
        assert_eq!(report.findings[0].expected, Some(1.0));
    }

    #[test]
    fn duplicate_ending_cash_cannot_pass_the_cash_control() {
        let duplicate = SAMPLE
            .replace(r#""ending_cash""#, r#""ending_cash","ending_cash""#)
            .replace("122.0]]", "122.0,122.0]]");
        let report = review_forecast(&duplicate).unwrap();
        assert!(report.failed);
        assert_eq!(report.findings.len(), 2);
        assert_eq!(report.findings[0].code, "FR-DUPLICATE-COLUMN");
        assert_eq!(report.findings[1].code, "FR-CASH-ROLLFORWARD");
        assert_eq!(report.findings[1].status, ForecastReviewStatus::NotRun);
    }
    #[test]
    fn rolls_exact_integer_balances_before_converting_to_binary64() {
        let mut sample = sample();
        sample["horizon_months"] = 2.into();
        sample["opening_cash"] = 9_007_199_254_740_993_u64.into();
        sample["forecast"]["index"] = json!(["2026-01", "2026-02"]);
        let row = sample["forecast"]["rows"][0].clone();
        let mut first = row.clone();
        first[15] = (-9_007_199_254_740_992_i64).into();
        first[16] = 9_007_199_254_740_993_u64.into();
        let mut second = row;
        second[15] = (-9_007_199_254_740_992_i64).into();
        second[16] = 0.into();
        sample["forecast"]["rows"] = json!([first, second]);
        let report = review_forecast(&sample.to_string()).unwrap();
        let cash: Vec<_> = report
            .findings
            .iter()
            .filter(|finding| finding.code == "FR-CASH-ROLLFORWARD")
            .collect();
        assert_eq!(cash.len(), 2);
        assert!(cash.iter().all(|finding| finding.expected == Some(1.0)));
    }
}
