//! Dated postings shared by the daily cash calculations.

use chrono::NaiveDate;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::Deserialize;

use crate::inputs::{date, magnitude};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub id: String,
    #[serde(deserialize_with = "date")]
    pub date: NaiveDate,
    pub receipts: f64,
    pub payments: f64,
}

impl Event {
    pub fn dated_amount(&self, start: NaiveDate) -> Result<(usize, i128), String> {
        let day = usize::try_from((self.date - start).num_days())
            .map_err(|_| format!("{} precedes window_start", self.id))?;
        magnitude(self.receipts, "receipts")?;
        magnitude(self.payments, "payments")?;
        Ok((day, cents(self.receipts)? - cents(self.payments)?))
    }
}

// Match Decimal(str(amount)) before rounding. Multiplying a binary float
// directly would round 1.005 down. Reject integers beyond exact f64 input.
pub fn cents(amount: f64) -> Result<i128, String> {
    if !amount.is_finite() || amount.abs() >= (1_u64 << 53) as f64 {
        return Err("expected a finite amount with magnitude below 2^53".into());
    }
    if amount.abs() < 0.005 {
        return Ok(0);
    }
    let text = serde_json::Value::from(amount).to_string();
    let value: Decimal = text
        .parse()
        .ok()
        .ok_or("amount is outside decimal precision")?;
    Ok((value * Decimal::ONE_HUNDRED)
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero)
        .mantissa())
}

pub fn dollars(cents: i128) -> f64 {
    // A single conversion also rounds large totals the same way as integer / 100.
    format!("{cents}e-2").parse().expect("decimal cents")
}
