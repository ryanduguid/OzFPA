use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    depreciation_amount::{CentsError, Decimal},
    depreciation_json as json,
    inputs::parse,
    monthly::month_start,
};

use super::{DepreciationEvidence, reconcile};

/// Result of reconciling opening, additions, depreciation and closing asset values.
#[derive(Debug, Serialize)]
pub struct MovementCheck {
    pub opening: String,
    pub additions: String,
    pub depreciation: String,
    pub closing: String,
    pub gap: String,
    pub closes: bool,
    pub reasons: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MovementConfig {
    opening: String,
    additions: String,
    depreciation: String,
    closing: String,
    tolerance: Option<String>,
}

/// Reconcile asset movement from exact decimal strings in a YAML or JSON object.
///
/// The default tolerance is $0.01. Each operation uses 28 significant digits
/// with ties to even.
pub fn asset_movement(config: &str) -> Result<MovementCheck, String> {
    let input: MovementConfig =
        parse(config).map_err(|error| format!("asset movement: {error}"))?;
    let decimal = |text: &str, field: &str| {
        Decimal::parse(text).map_err(|_| format!("{field} must be a finite decimal"))
    };
    let opening = decimal(&input.opening, "opening")?;
    let additions = decimal(&input.additions, "additions")?;
    let depreciation = decimal(&input.depreciation, "depreciation")?;
    let closing = decimal(&input.closing, "closing")?;
    let tolerance = decimal(input.tolerance.as_deref().unwrap_or("0.01"), "tolerance")?;
    let (gap, reason) = reconcile(
        [&opening, &additions, &depreciation, &closing],
        &tolerance,
        false,
    )?;
    Ok(MovementCheck {
        opening: opening.to_string(),
        additions: additions.to_string(),
        depreciation: depreciation.to_string(),
        closing: closing.to_string(),
        gap: gap.to_string(),
        closes: reason.is_none(),
        reasons: reason.into_iter().collect(),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleConfig {
    months: Vec<String>,
    purchases: Option<Vec<Purchase>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Purchase {
    month: String,
    amount: f64,
}

/// One forecast month with asset purchase cash flows and depreciation expenses.
#[derive(Debug, Serialize)]
pub struct DepreciationMonth {
    pub month: String,
    #[serde(serialize_with = "json::forecast_float")]
    pub depreciation_expense: f64,
    #[serde(serialize_with = "json::forecast_float")]
    pub asset_purchases: f64,
    #[serde(serialize_with = "json::forecast_float")]
    pub cash_effect: f64,
    #[serde(serialize_with = "json::forecast_float")]
    pub profit_effect: f64,
}

fn spread_charge(charge: &Decimal, count: usize, label: &str) -> Result<(f64, f64, usize), String> {
    if !charge.to_string().parse::<f64>().is_ok_and(f64::is_finite) {
        return Err(format!(
            "{label}: charge {charge} is outside the range a forecast series can carry."
        ));
    }
    let cents = charge.cents().map_err(|error| match error {
        CentsError::TooWide => {
            format!("{label}: charge {charge} has too many digits to spread in cents")
        }
        CentsError::Fractional => format!("{label}: charge {charge} is not a whole-cent amount"),
    })?;
    let regular = cents / count as i128;
    let extra = (cents % count as i128).unsigned_abs() as usize;
    let regular_amount = forecast_value(regular, label)?;
    let leading_amount = if extra == 0 {
        regular_amount
    } else {
        forecast_value(regular + cents.signum(), label)?
    };
    Ok((regular_amount, leading_amount, extra))
}

/// Spread an evidenced charge in whole cents across the given months.
///
/// Extra cents go to the first rows in the supplied order. Purchases outside
/// those months are refused, and only purchases contribute to the cash effect.
pub fn depreciation_schedule(
    evidence: &DepreciationEvidence,
    config: &str,
) -> Result<Vec<DepreciationMonth>, String> {
    let input: ScheduleConfig =
        parse(config).map_err(|error| format!("depreciation schedule: {error}"))?;
    if !evidence.usable() {
        return Err(format!(
            "{}: this evidence cannot support a figure, so there is nothing to spread, and a refusal is not a nil amount. {}",
            evidence.label(),
            evidence.refusal_reasons().join("; ")
        ));
    }
    let count = input.months.len();
    if count == 0 {
        return Err("no months to spread the charge across".into());
    }
    for month in &input.months {
        month_start(month)?;
    }
    let charge = evidence.charge().expect("usable evidence has a charge");
    let (regular_amount, leading_amount, extra) = spread_charge(charge, count, evidence.label())?;
    let purchases = align_purchases(
        &input.months,
        input.purchases.as_deref().unwrap_or_default(),
    )?;
    Ok(input
        .months
        .into_iter()
        .zip(purchases)
        .enumerate()
        .map(|(index, (month, purchase))| {
            let depreciation = if index < extra {
                leading_amount
            } else {
                regular_amount
            };
            DepreciationMonth {
                month,
                depreciation_expense: depreciation,
                asset_purchases: purchase,
                cash_effect: -purchase,
                profit_effect: -depreciation,
            }
        })
        .collect())
}

pub(super) fn forecast_value(cents: i128, label: &str) -> Result<f64, String> {
    let number = format!("{cents}e-2");
    let exact = Decimal::parse(&number).expect("signed whole cents");
    let value: f64 = number.parse().expect("signed whole cents");
    let shortest = Decimal::parse(&json::float_text(value)).expect("finite monthly charge");
    let fixed = Decimal::parse(&format!("{value:.2}")).expect("finite monthly charge");
    if shortest.same_value(&exact) && fixed.same_value(&exact) {
        Ok(value)
    } else {
        Err(format!(
            "{label}: the forecast series cannot preserve whole cents for a monthly charge of {exact}."
        ))
    }
}

fn align_purchases(months: &[String], purchases: &[Purchase]) -> Result<Vec<f64>, String> {
    for purchase in purchases {
        month_start(&purchase.month)?;
        if !purchase.amount.is_finite() {
            return Err(format!(
                "asset purchases for {} must be finite",
                purchase.month
            ));
        }
    }
    let month_set: BTreeSet<_> = months.iter().collect();
    let outside: BTreeSet<_> = purchases
        .iter()
        .map(|purchase| &purchase.month)
        .filter(|month| !month_set.contains(month))
        .collect();
    if let Some(first) = outside.first() {
        return Err(format!(
            "{} asset purchase(s) fall outside the schedule's months, first Period('{first}', 'M'); pass purchases indexed by the schedule's periods",
            outside.len()
        ));
    }
    if purchases.iter().map(|purchase| &purchase.month).eq(months) {
        return Ok(purchases.iter().map(|purchase| purchase.amount).collect());
    }
    let by_month: BTreeMap<_, _> = purchases
        .iter()
        .map(|purchase| (&purchase.month, purchase.amount))
        .collect();
    if by_month.len() != purchases.len() {
        return Err("cannot reindex on an axis with duplicate labels".into());
    }
    Ok(months
        .iter()
        .map(|month| by_month.get(month).copied().unwrap_or_default())
        .collect())
}
