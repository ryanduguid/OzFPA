//! Proposed ATO payment plans and their weekly scenario flows.

use std::{borrow::Cow, sync::LazyLock};

use jiff::civil::Date;
use num_bigint::BigUint;
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use yaml_serde::Value;

use crate::inputs::{Flow, date, horizon, non_null, parse, window_week};
use crate::role_payments::decimal as unsigned_decimal;
use crate::tax_dates::next_business_day;

const FLOW_NAME: &str = "Proposed ATO payment plan (estimate, not ATO approved)";
const ESTIMATE_NOTE: &str = concat!(
    "Estimate only, not an ATO figure, and not an ATO approved payment plan. The ATO decides ",
    "whether to accept a plan and on what terms, and GIC keeps accruing until the debt is paid."
);
const DECIMAL_PRECISION: u32 = 28;
// A non-clearing payment leaves at least half a cent. The bundled daily rates
// keep the interest on that balance above a millionth of a dollar, so 40
// fractional places retain all 28 significant digits of each operation.
const SCALE: u32 = 40;
const CENT_TICKS: u128 = 10_u128.pow(SCALE - 2);

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Frequency {
    Weekly,
    Fortnightly,
    #[default]
    Monthly,
}

impl Frequency {
    fn instalment_on(&self, first: Date, offset: u32) -> Result<Date, String> {
        let day = match self {
            Self::Weekly => crate::calendar::add_days(first, 7 * i64::from(offset)),
            Self::Fortnightly => crate::calendar::add_days(first, 14 * i64::from(offset)),
            Self::Monthly => crate::calendar::add_months(first, i64::from(offset)),
        };
        day.filter(|day| day.year() <= 9999)
            .ok_or_else(|| "instalment date outside calendar".into())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Terms {
    amount_owed: Value,
    #[serde(deserialize_with = "date")]
    due_date: Date,
    upfront: Value,
    #[serde(deserialize_with = "date")]
    upfront_on: Date,
    instalment: Value,
    #[serde(deserialize_with = "date")]
    first_instalment_on: Date,
    #[serde(default)]
    frequency: Frequency,
}

fn positive_cents(amount: &Value, field: &str) -> Result<u128, String> {
    let invalid = || format!("{field} must be a positive amount in whole cents");
    let precision = || format!("{field} exceeds decimal cent precision");
    let text = match amount {
        Value::Number(value) => Cow::Owned(value.to_string()),
        Value::String(value) => Cow::Borrowed(value.as_str()),
        _ => return Err(invalid()),
    };
    let (value, places) = unsigned_decimal(&text).ok_or_else(invalid)?;
    let digits = value.to_str_radix(10);
    let significant = digits.trim_end_matches('0');
    if significant.is_empty() {
        return Err(invalid());
    }
    let trimmed = (digits.len() - significant.len()) as i64;
    let places = places.checked_sub(trimmed).ok_or_else(precision)?;
    if places > 2 {
        return Err(invalid());
    }
    let zeroes = 2_i64
        .checked_sub(places)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|&value| value <= DECIMAL_PRECISION)
        .ok_or_else(precision)?;
    if significant.len() as u32 + zeroes > DECIMAL_PRECISION {
        return Err(precision());
    }
    let amount = significant
        .parse::<u128>()
        .expect("validated cent precision");
    Ok(amount * 10_u128.pow(zeroes))
}

// Round the exact ratio in ticks to the Python Decimal context, half to even.
fn round_decimal(numerator: BigUint, denominator: &BigUint) -> BigUint {
    let quotient = &numerator / denominator;
    let digits = quotient.to_str_radix(10).len() as u32;
    let unit = BigUint::from(10_u8).pow(digits.saturating_sub(DECIMAL_PRECISION));
    let base = quotient / &unit;
    let step = denominator * &unit;
    let remainder = (numerator - &base * &step) * 2_u8;
    let increase = remainder > step || (remainder == step && base.bit(0));
    (base + u8::from(increase)) * unit
}

fn rounded(ticks: BigUint) -> BigUint {
    round_decimal(ticks, &BigUint::ONE)
}

// Quantising to cents uses half-up and still has the 28-digit precision limit.
fn cents(ticks: &BigUint) -> Result<BigUint, String> {
    let amount = (ticks + CENT_TICKS / 2) / CENT_TICKS;
    if amount.to_str_radix(10).len() > DECIMAL_PRECISION as usize {
        return Err("payment plan exceeds decimal cent precision".into());
    }
    Ok(amount)
}

fn dollars(value: &BigUint, places: u32) -> f64 {
    format!("{value}e-{places}")
        .parse()
        .expect("finite payment plan amount")
}

fn displayed_balance(owed: &BigUint, gic: &BigUint, paid: &BigUint) -> f64 {
    // Keep the two Decimal operations used for the displayed balance.
    let total = rounded(owed + gic * CENT_TICKS);
    if &total >= paid {
        dollars(&rounded(total - paid), SCALE)
    } else {
        -dollars(&rounded(paid - total), SCALE)
    }
}

#[derive(Deserialize)]
struct GicRate {
    #[serde(rename = "from", deserialize_with = "date")]
    effective_from: Date,
    #[serde(deserialize_with = "daily_rates")]
    rate: [BigUint; 2],
}

fn daily_rates<'de, D: Deserializer<'de>>(input: D) -> Result<[BigUint; 2], D::Error> {
    let annual = f64::deserialize(input)?;
    let (rate, places) = unsigned_decimal(&annual.to_string())
        .ok_or_else(|| D::Error::custom("invalid GIC rate"))?;
    let scale = i64::from(SCALE)
        .checked_sub(places)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| D::Error::custom("GIC rate exceeds decimal scale"))?;
    let annual = rate * BigUint::from(10_u8).pow(scale);
    Ok([365_u16, 366].map(|days| round_decimal(annual.clone(), &BigUint::from(days))))
}

#[derive(Deserialize)]
struct GicTable {
    #[serde(deserialize_with = "date")]
    reviewed_until: Date,
    schedule: Vec<GicRate>,
}

impl GicTable {
    fn rate(&self, day: Date) -> Result<&BigUint, String> {
        if day > self.reviewed_until {
            return Err(format!(
                "the schedule was verified only to {}; re-verify it against its sources and extend reviewed_until before forecasting {day}",
                self.reviewed_until
            ));
        }
        let end = self
            .schedule
            .partition_point(|entry| entry.effective_from <= day);
        let rate = end
            .checked_sub(1)
            .map(|index| &self.schedule[index])
            .ok_or_else(|| format!("no rate effective on {day}"))?;
        let leap = Date::new(day.year(), 2, 29).is_ok();
        Ok(&rate.rate[usize::from(leap)])
    }
}

static GIC: LazyLock<GicTable> = LazyLock::new(|| {
    let mut table: GicTable = yaml_serde::from_str(include_str!("../pyfpa/au/data/gic.yaml"))
        .expect("bundled GIC schedule");
    table.schedule.sort_by_key(|entry| entry.effective_from);
    table
});

/// One payment and the interest and balance at the end of its date.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanPayment {
    pub period_label: String,
    #[serde(deserialize_with = "date")]
    pub due_date: Date,
    pub amount: f64,
    pub gic_accrued: f64,
    pub closing_balance: f64,
}

/// The proposed schedule, estimated general interest charge and total paid.
#[derive(Debug, Serialize)]
pub struct PaymentPlanEstimate {
    pub schedule: Vec<PlanPayment>,
    pub estimated_gic: f64,
    pub total_paid: f64,
    pub note: &'static str,
}

/// Estimate payments and daily interest from the effective due date.
pub fn payment_plan_estimate(config: &str) -> Result<PaymentPlanEstimate, String> {
    let terms: Terms = parse(config)?;
    let owed = positive_cents(&terms.amount_owed, "amount_owed")?;
    let upfront = positive_cents(&terms.upfront, "upfront")?;
    let instalment = positive_cents(&terms.instalment, "instalment")?;
    if upfront >= owed {
        return Err("an upfront payment of the whole amount needs no payment plan".into());
    }
    if next_business_day(terms.due_date)? != terms.due_date {
        return Err(format!(
            "{} is not a business day; pass the effective due date",
            terms.due_date
        ));
    }
    if terms.upfront_on < terms.due_date {
        return Err("upfront_on cannot be before the due date".into());
    }
    if terms.first_instalment_on <= terms.upfront_on {
        return Err("first_instalment_on must be after upfront_on".into());
    }
    plan_rows(&terms, owed, upfront, instalment)
}

fn apply_payment(
    balance: &mut BigUint,
    paid: &mut BigUint,
    limit: &BigUint,
) -> Result<(BigUint, bool), String> {
    let due = cents(balance)?;
    // A payment equal to the rounded balance clears even at a half cent.
    let cleared = &due <= limit;
    let payment = due.min(limit.clone());
    let ticks = &payment * CENT_TICKS;
    *paid = rounded(std::mem::take(paid) + &ticks);
    if !cleared {
        *balance = rounded(std::mem::take(balance) - ticks);
    }
    Ok((payment, cleared))
}

fn plan_payment_row(
    number: u32,
    day: Date,
    payment: &BigUint,
    owed: &BigUint,
    gic_so_far: &BigUint,
    shown: &BigUint,
    paid: &BigUint,
) -> PlanPayment {
    PlanPayment {
        period_label: if number == 0 {
            "upfront".into()
        } else {
            format!("instalment {number}")
        },
        due_date: day,
        amount: dollars(payment, 2),
        gic_accrued: dollars(&(gic_so_far - shown), 2),
        closing_balance: displayed_balance(owed, gic_so_far, paid),
    }
}

fn accrue_gic(
    day: Date,
    scale: &BigUint,
    balance: &mut BigUint,
    gic: &mut BigUint,
) -> Result<(), String> {
    let interest = round_decimal(&*balance * GIC.rate(day)?, scale);
    *balance = rounded(std::mem::take(balance) + &interest);
    *gic = rounded(std::mem::take(gic) + interest);
    Ok(())
}

fn cleared_estimate(
    schedule: Vec<PlanPayment>,
    gic_so_far: &BigUint,
    paid: &BigUint,
) -> PaymentPlanEstimate {
    PaymentPlanEstimate {
        schedule,
        estimated_gic: dollars(gic_so_far, 2),
        total_paid: dollars(paid, SCALE),
        note: ESTIMATE_NOTE,
    }
}

fn plan_rows(
    terms: &Terms,
    owed: u128,
    upfront: u128,
    instalment: u128,
) -> Result<PaymentPlanEstimate, String> {
    let scale = BigUint::from(CENT_TICKS) * 100_u8;
    let owed = BigUint::from(owed) * CENT_TICKS;
    let (mut balance, mut gic, mut paid, mut shown) =
        (owed.clone(), BigUint::ZERO, BigUint::ZERO, BigUint::ZERO);
    let (mut day, mut pay_on, mut number) = (terms.due_date, terms.upfront_on, 0);
    let (upfront, instalment) = (BigUint::from(upfront), BigUint::from(instalment));
    let mut schedule = Vec::new();
    loop {
        let pay_day = day == pay_on;
        let (payment, cleared) = if pay_day {
            let limit = if number == 0 { &upfront } else { &instalment };
            apply_payment(&mut balance, &mut paid, limit)?
        } else {
            (BigUint::ZERO, false)
        };
        if !cleared {
            accrue_gic(day, &scale, &mut balance, &mut gic)?;
        }
        if pay_day {
            let gic_so_far = cents(&gic)?;
            schedule.push(plan_payment_row(
                number,
                day,
                &payment,
                &owed,
                &gic_so_far,
                &shown,
                &paid,
            ));
            if cleared {
                return Ok(cleared_estimate(schedule, &gic_so_far, &paid));
            }
            shown = gic_so_far;
            pay_on = terms
                .frequency
                .instalment_on(terms.first_instalment_on, number)?;
            number += 1;
        }
        day = day
            .tomorrow()
            .ok()
            .ok_or("payment plan date outside calendar")?;
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WeeklyInput {
    #[serde(deserialize_with = "date")]
    window_start: Date,
    #[serde(default = "horizon")]
    weeks: usize,
    #[serde(deserialize_with = "non_null")]
    schedule: Vec<PlanPayment>,
}

/// Place a payment plan's disbursements in a weekly cash forecast scenario.
pub fn payment_plan_weekly_flows(config: &str) -> Result<Vec<Flow>, String> {
    let input: WeeklyInput = parse(config)?;
    if input.weeks == 0 {
        return Err("weeks must be a whole number of weeks, 1 or more".into());
    }
    let mut flows = Vec::new();
    for row in input.schedule {
        if let Some(week) = window_week(row.due_date, input.window_start, input.weeks) {
            if !row.amount.is_finite() {
                return Err("payment plan amount must be finite".into());
            }
            if row.amount >= 0.0 {
                flows.push(Flow::once(
                    format!("{FLOW_NAME} {}", row.period_label),
                    row.amount,
                    week,
                ));
            }
        }
    }
    Ok(flows)
}

#[cfg(test)]
#[path = "payment_plan_tests.rs"]
mod tests;
