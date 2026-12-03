//! Check that each closed week carries the same cash balance into the next.

use chrono::NaiveDate;
use serde::Deserialize;

use crate::inputs::{Config, parse_date};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Actual {
    pub receipts: f64,
    pub disbursements: f64,
    pub ending_cash: f64,
}

pub(crate) fn reconcile<'a>(
    cfg: &Config,
    actuals: impl ExactSizeIterator<Item = (&'a String, &'a Actual)>,
) -> Result<(NaiveDate, f64), String> {
    if !(1..=cfg.weeks).contains(&actuals.len()) {
        return Err("supply one or more closed weeks inside the forecast".into());
    }
    let start = cfg.window_start.ok_or("actuals need window_start")?;
    let mut balance = cfg.opening_cash;
    for (i, (label, row)) in actuals.enumerate() {
        if (parse_date(label)? - start).num_days() != 7 * i as i64 {
            return Err(format!(
                "expected consecutive actuals from {start}, got {label}"
            ));
        }
        // Carry the reported close, preserving the Python order of operations.
        let expected = balance + row.receipts - row.disbursements;
        if !expected.is_finite()
            || !row.ending_cash.is_finite()
            || (row.ending_cash - expected).abs() > 0.005
        {
            return Err(format!("actual balance does not reconcile for {label}"));
        }
        balance = row.ending_cash;
    }
    Ok((start, balance))
}
