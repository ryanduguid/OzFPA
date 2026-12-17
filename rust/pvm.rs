// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! An exact price, volume and mix bridge between two periods.

use std::{borrow::Cow, collections::HashSet};

use num_bigint::{BigInt, BigUint, Sign};
use serde::{Deserialize, Serialize, Serializer};
use yaml_serde::{Mapping, Value};

use crate::{inputs::parse, python_text::decimal_digit};

const FIELDS: [&str; 4] = [
    "prior_units",
    "current_units",
    "prior_price",
    "current_price",
];
const METHOD: &str = concat!(
    "Volume: change in total units at prior prices and prior mix. ",
    "Mix: change in each line's share of units, at prior prices and current total units. ",
    "Price: change in price at current units. Each line's revenue is rounded half up to cents ",
    "at each stage, so the three effects sum exactly to the change in revenue.",
);

/// The revenue change and its effects in signed cents.
#[derive(Debug, Serialize)]
pub struct PriceVolumeMix {
    #[serde(rename = "total", serialize_with = "money")]
    pub total_cents: BigInt,
    #[serde(rename = "volume", serialize_with = "money")]
    pub volume_cents: BigInt,
    #[serde(rename = "mix", serialize_with = "money")]
    pub mix_cents: BigInt,
    #[serde(rename = "price", serialize_with = "money")]
    pub price_cents: BigInt,
    pub lines: Vec<PriceVolumeMixLine>,
    pub method: &'static str,
}

/// One input line's revenue at the two endpoints and its signed effects.
#[derive(Debug, Serialize)]
pub struct PriceVolumeMixLine {
    pub line: String,
    #[serde(rename = "prior", serialize_with = "money")]
    pub prior_cents: BigInt,
    #[serde(rename = "current", serialize_with = "money")]
    pub current_cents: BigInt,
    #[serde(rename = "volume", serialize_with = "money")]
    pub volume_cents: BigInt,
    #[serde(rename = "mix", serialize_with = "money")]
    pub mix_cents: BigInt,
    #[serde(rename = "price", serialize_with = "money")]
    pub price_cents: BigInt,
    #[serde(rename = "total", serialize_with = "money")]
    pub total_cents: BigInt,
}

fn money<S: Serializer>(cents: &BigInt, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&formatted(cents))
}

fn formatted(cents: &BigInt) -> String {
    let sign = if cents.sign() == Sign::Minus { "-" } else { "" };
    let digits = cents.magnitude().to_str_radix(10);
    let (whole, fraction) = digits.split_at(digits.len().saturating_sub(2));
    format!("{sign}{whole:0>1}.{fraction:0>2}")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    lines: Vec<Mapping>,
}

struct Amount {
    coefficient: BigUint,
    scale: u32,
}

fn plain_decimal(text: &str) -> Option<Amount> {
    let text = if text.is_ascii() {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.chars().map(decimal_digit).collect::<String>())
    };
    let (whole, fraction) = match text.split_once('.') {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (text.as_ref(), ""),
    };
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let fraction = fraction.trim_end_matches('0');
    let scale = u32::try_from(fraction.len()).ok()?;
    let coefficient = if fraction.is_empty() {
        whole.parse().ok()?
    } else {
        [whole, fraction].concat().parse().ok()?
    };
    Some(Amount { coefficient, scale })
}

fn amount(value: &Value) -> Result<Amount, &'static str> {
    const TYPE_ERROR: &str = "must be a decimal string or integer";
    match value {
        Value::String(text) => {
            plain_decimal(text).ok_or("must be written as plain digits, such as 12.50")
        }
        Value::Number(number) => number
            .as_u64()
            .map(|value| Amount {
                coefficient: value.into(),
                scale: 0,
            })
            .ok_or(if number.is_i64() {
                "must be finite and non-negative"
            } else {
                TYPE_ERROR
            }),
        _ => Err(TYPE_ERROR),
    }
}

struct Line<'a> {
    name: &'a str,
    prior_units: Amount,
    current_units: Amount,
    prior_price: Amount,
    current_price: Amount,
}

fn parse_line<'a>(row: &'a Mapping, names: &mut HashSet<&'a str>) -> Result<Line<'a>, String> {
    let name = row
        .get("line")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty() && names.insert(*name))
        .ok_or("Each line needs a unique non-empty name")?;
    if FIELDS.iter().any(|field| !row.contains_key(*field)) {
        return Err(format!("{name} needs {}", FIELDS.join(", ")));
    }
    let [prior_units, current_units, prior_price, current_price] =
        FIELDS.map(|field| amount(&row[field]).map_err(|error| format!("{name} {field} {error}")));
    Ok(Line {
        name,
        prior_units: prior_units?,
        current_units: current_units?,
        prior_price: prior_price?,
        current_price: current_price?,
    })
}

fn power_of_ten(places: u32) -> BigUint {
    BigUint::from(10_u8).pow(places)
}

fn revenue_in_cents(units: &Amount, price: &Amount) -> (BigUint, BigUint) {
    (
        &units.coefficient * &price.coefficient * 100_u8,
        power_of_ten(units.scale) * power_of_ten(price.scale),
    )
}

fn rounded_cents(numerator: BigUint, denominator: &BigUint) -> BigInt {
    // Adding half the denominator before dividing rounds a non-negative ratio half up.
    BigInt::from((numerator + denominator / 2_u8) / denominator)
}

fn rounded_revenue(units: &Amount, price: &Amount) -> BigInt {
    let (revenue, scale) = revenue_in_cents(units, price);
    rounded_cents(revenue, &scale)
}

fn build_pvm_line(
    row: Line<'_>,
    prior_units: &BigUint,
    current_units: &BigUint,
    totals: &mut [BigInt; 4],
) -> PriceVolumeMixLine {
    let (prior_revenue, scale) = revenue_in_cents(&row.prior_units, &row.prior_price);
    let at_volume = rounded_cents(&prior_revenue * current_units, &(&scale * prior_units));
    let prior_cents = rounded_cents(prior_revenue, &scale);
    let at_units = rounded_revenue(&row.current_units, &row.prior_price);
    let current_cents = rounded_revenue(&row.current_units, &row.current_price);
    let volume_cents = &at_volume - &prior_cents;
    let mix_cents = &at_units - &at_volume;
    let price_cents = &current_cents - &at_units;
    let total_cents = &current_cents - &prior_cents;
    for (total, effect) in
        totals
            .iter_mut()
            .zip([&total_cents, &volume_cents, &mix_cents, &price_cents])
    {
        *total += effect;
    }
    PriceVolumeMixLine {
        line: row.name.into(),
        prior_cents,
        current_cents,
        volume_cents,
        mix_cents,
        price_cents,
        total_cents,
    }
}

/// Split the change in revenue from the `lines` in the supplied YAML or JSON.
///
/// Use comparable units, unique line names, and non-negative integer or
/// plain decimal amounts. Prior units must total more than zero.
pub fn price_volume_mix(config: &str) -> Result<PriceVolumeMix, String> {
    // JSON permits surrogate pairs in escaped names. The YAML reader does not.
    let input: Input = serde_json::from_str(config).or_else(|_| parse(config))?;
    calculate(&input.lines)
}

fn calculate(rows: &[Mapping]) -> Result<PriceVolumeMix, String> {
    if rows.is_empty() {
        return Err("At least one line is required".into());
    }
    let mut names = HashSet::with_capacity(rows.len());
    let lines = rows
        .iter()
        .map(|row| parse_line(row, &mut names))
        .collect::<Result<Vec<_>, _>>()?;
    let unit_scale = lines
        .iter()
        .map(|row| row.prior_units.scale.max(row.current_units.scale))
        .max()
        .unwrap_or(0);

    // The two totals use the same scale, which cancels in their ratio.
    let mut prior_units = BigUint::ZERO;
    let mut current_units = BigUint::ZERO;
    for row in &lines {
        prior_units +=
            &row.prior_units.coefficient * power_of_ten(unit_scale - row.prior_units.scale);
        current_units +=
            &row.current_units.coefficient * power_of_ten(unit_scale - row.current_units.scale);
    }
    if prior_units == BigUint::ZERO {
        return Err("Prior units total zero, so volume and mix are undefined".into());
    }

    let mut totals: [BigInt; 4] = Default::default();
    let output = lines
        .into_iter()
        .map(|row| build_pvm_line(row, &prior_units, &current_units, &mut totals))
        .collect();
    let [total_cents, volume_cents, mix_cents, price_cents] = totals;
    Ok(PriceVolumeMix {
        total_cents,
        volume_cents,
        mix_cents,
        price_cents,
        lines: output,
        method: METHOD,
    })
}

#[path = "revenue_bridge.rs"]
mod ledger;
pub use ledger::revenue_bridge;

#[cfg(test)]
#[path = "pvm_tests.rs"]
mod tests;
