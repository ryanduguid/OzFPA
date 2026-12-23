//! Check that each closed week carries the same cash balance into the next.

use jiff::civil::Date;
use serde::Deserialize;

use crate::inputs::{Config, parse_date};

// Python keeps integer arithmetic exact until an operand is a float. The
// YAML integers fit in i64 or u64, so i128 also holds their intermediate sums.
#[derive(Clone, Copy, Deserialize)]
#[serde(from = "yaml_serde::Number")]
pub(crate) enum Amount {
    Integer(i128),
    Float(f64),
}

impl From<yaml_serde::Number> for Amount {
    fn from(n: yaml_serde::Number) -> Self {
        if let Some(v) = n.as_u64() {
            Self::Integer(v.into())
        } else if let Some(v) = n.as_i64() {
            Self::Integer(v.into())
        } else {
            Self::Float(n.as_f64().expect("YAML number"))
        }
    }
}

impl Amount {
    pub fn value(self) -> f64 {
        match self {
            Self::Integer(n) => n as f64,
            Self::Float(x) => x,
        }
    }
}

impl std::ops::Add for Amount {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        match (self, rhs) {
            (Self::Integer(a), Self::Integer(b)) => Self::Integer(a + b),
            _ => Self::Float(self.value() + rhs.value()),
        }
    }
}

impl std::ops::Sub for Amount {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        match (self, rhs) {
            (Self::Integer(a), Self::Integer(b)) => Self::Integer(a - b),
            _ => Self::Float(self.value() - rhs.value()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Actual {
    pub receipts: Amount,
    pub disbursements: Amount,
    pub ending_cash: Amount,
}

pub(crate) fn reconcile<'a>(
    cfg: &Config,
    actuals: impl ExactSizeIterator<Item = (&'a String, &'a Actual)>,
) -> Result<(Date, f64), String> {
    if !(1..=cfg.weeks).contains(&actuals.len()) {
        return Err("supply one or more closed weeks inside the forecast".into());
    }
    let start = cfg.window_start.ok_or("actuals need window_start")?;
    let mut balance = Amount::Float(cfg.opening_cash);
    for (i, (label, row)) in actuals.enumerate() {
        if i64::from((parse_date(label)? - start).get_days()) != 7 * i as i64 {
            return Err(format!(
                "expected consecutive actuals from {start}, got {label}"
            ));
        }
        // Carry the reported close, preserving the Python order of operations.
        let expected = balance + row.receipts - row.disbursements;
        let difference = (row.ending_cash - expected).value();
        if !difference.is_finite() || difference.abs() > 0.005 {
            return Err(format!("actual balance does not reconcile for {label}"));
        }
        balance = row.ending_cash;
    }
    Ok((start, balance.value()))
}
