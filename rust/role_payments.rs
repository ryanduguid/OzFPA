//! Exact role amounts for a dated payroll forecast.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use num_bigint::BigUint;
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use yaml_serde::Value;

use crate::{
    inputs::{date, name, space},
    python_text::decimal_digit,
};

// A finite f64 gross can have 309 digits before the decimal point.
const CENT_DIGITS: usize = 311;

/// A role's regular gross pay and previously calculated withholding in AUD.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RolePayment {
    pub role_name: String,
    #[serde(deserialize_with = "date")]
    pub payday: NaiveDate,
    #[serde(deserialize_with = "decimal_text")]
    pub earnings: String,
    #[serde(deserialize_with = "decimal_text")]
    pub withholding: String,
}

fn decimal_text<'de, D: Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    match Value::deserialize(input)? {
        Value::String(value) => Ok(value),
        _ => Err(D::Error::custom("role amounts must be quoted decimals")),
    }
}

pub(crate) fn decimal_spelling(text: &str) -> Cow<'_, str> {
    let text = text.trim_matches(space);
    if text.is_ascii() && !text.contains('_') {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.chars()
            .filter(|&ch| ch != '_')
            .map(decimal_digit)
            .collect(),
    )
}

pub(crate) fn decimal(text: &str) -> Option<(BigUint, i64)> {
    let text = decimal_spelling(text);
    let (number, exponent) = match text.split_once(['e', 'E']) {
        Some((number, exponent)) => (number, exponent.parse::<i64>().ok()?),
        None => (text.as_ref(), 0),
    };
    let unsigned = number.strip_prefix(['+', '-']).unwrap_or(number);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let scale = i64::try_from(fraction.len()).ok()?.checked_sub(exponent)?;
    let digits = [whole, fraction].concat();
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some((BigUint::ZERO, scale));
    }
    if number.starts_with('-') || digits.len() > CENT_DIGITS {
        return None;
    }
    Some((digits.parse().ok()?, scale))
}

fn shift(value: BigUint, places: u32) -> BigUint {
    value * BigUint::from(10_u8).pow(places)
}

pub(crate) fn cents(text: &str) -> Result<BigUint, String> {
    let (value, scale) =
        decimal(text).ok_or("role amounts must be finite decimals of 0 or more")?;
    if scale > 2 {
        return Err("role amounts must have at most 2 decimal places".into());
    }
    if value == BigUint::ZERO {
        return Ok(value);
    }
    let places = 2_i64
        .checked_sub(scale)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|&value| value <= CENT_DIGITS as u32)
        .ok_or("role amount exceeds the range of a finite gross wage")?;
    Ok(shift(value, places))
}

fn exact(value: &BigUint) -> Result<(), String> {
    // Match Decimal's 28 significant digits with its Inexact trap enabled.
    // At most 93 bits fit in 28 digits. Trailing zeroes do not cost precision.
    if value.bits() > 93 && value.to_str_radix(10).trim_end_matches('0').len() > 28 {
        return Err("role_withholding amounts cannot be added exactly".into());
    }
    Ok(())
}

fn dollars(cents: &BigUint) -> f64 {
    format!("{cents}e-2").parse().expect("integer cents")
}

#[derive(Default)]
pub(crate) struct Pay {
    gross: BigUint,
    tax: BigUint,
    count: usize,
}

impl Pay {
    fn add(&mut self, gross: &BigUint, tax: &BigUint, count: usize) -> Result<(), String> {
        self.gross += gross;
        exact(&self.gross)?;
        self.tax += tax;
        exact(&self.tax)?;
        self.count += count;
        Ok(())
    }

    fn matches_gross(&self, gross: f64) -> Result<bool, String> {
        let text = serde_json::Value::from(gross).to_string();
        let (gross, scale) = decimal(&text).expect("finite non-negative gross");
        let places = scale.max(3);
        let expected = shift(gross, (places - scale) as u32);
        let actual = shift(self.gross.clone(), (places - 2) as u32);
        let difference = if actual >= expected {
            actual - expected
        } else {
            expected - actual
        };
        exact(&difference)?;
        let half_cents = BigUint::from(self.count.max(1)) * 5_u8;
        Ok(difference <= shift(half_cents, (places - 3) as u32))
    }

    pub(crate) fn amounts(&self) -> Result<[f64; 2], String> {
        let net = &self.gross - &self.tax;
        exact(&net)?;
        Ok([dollars(&net), dollars(&self.tax)])
    }
}

pub(crate) type RolePayments = BTreeMap<NaiveDate, Pay>;

pub(crate) fn by_payday(
    payments: &[RolePayment],
    declared: &BTreeSet<NaiveDate>,
) -> Result<RolePayments, String> {
    let mut seen = BTreeSet::new();
    let mut totals = RolePayments::new();
    for payment in payments {
        name(&payment.role_name)?;
        if !seen.insert((&payment.role_name, payment.payday)) {
            return Err("role_withholding repeats a role and payday".into());
        }
        if !declared.contains(&payment.payday) {
            return Err("role_withholding contains an undeclared payday".into());
        }
        let gross = cents(&payment.earnings)?;
        let tax = cents(&payment.withholding)?;
        if tax > gross {
            return Err("withholding cannot exceed the role's earnings".into());
        }
        totals
            .entry(payment.payday)
            .or_default()
            .add(&gross, &tax, 1)?;
    }
    Ok(totals)
}

pub(crate) fn reconcile(
    roles: &RolePayments,
    period: &str,
    gross: f64,
    bonuses: f64,
    days: &[NaiveDate],
) -> Result<f64, String> {
    if bonuses != 0.0 {
        return Err("role_withholding requires regular earnings without bonuses".into());
    }
    let unreconciled = || format!("role_withholding earnings do not reconcile to {period}");
    if !gross.is_finite() || gross < 0.0 {
        return Err(unreconciled());
    }
    let mut total = Pay::default();
    for pay in days.iter().filter_map(|day| roles.get(day)) {
        total.add(&pay.gross, &pay.tax, pay.count)?;
    }
    if !total.matches_gross(gross)? {
        return Err(unreconciled());
    }
    if gross != 0.0 && days.iter().any(|day| !roles.contains_key(day)) {
        return Err(format!("role_withholding is missing a payday in {period}"));
    }
    Ok(dollars(&total.tax))
}
