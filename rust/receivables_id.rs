use super::Receipt;
use crate::capital::{PreciseSum, precise_sum};
use crate::inputs::{date, name, parse};
use crate::monthly::ordinal;
use chrono::NaiveDate;
use std::collections::BTreeMap;

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, de::Error};
use yaml_serde::Value;

/// Preserve the original invoice label in reports, including leading zeroes in text.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Id {
    Text(String),
    Integer(i64),
    Unsigned(u64),
}

impl Serialize for Id {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(s) => serializer.serialize_str(s),
            Self::Integer(n) => serializer.serialize_i64(*n),
            Self::Unsigned(n) => serializer.serialize_u64(*n),
        }
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IdVisitor;

        impl serde::de::Visitor<'_> for IdVisitor {
            type Value = Id;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string or integer invoice id")
            }

            fn visit_str<E: Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(Id::Text(v.to_owned()))
            }

            fn visit_string<E: Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(Id::Text(v))
            }

            fn visit_i64<E: Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(Id::Integer(v))
            }

            fn visit_u64<E: Error>(self, v: u64) -> Result<Self::Value, E> {
                match i64::try_from(v) {
                    Ok(n) => Ok(Id::Integer(n)),
                    Err(_) => Ok(Id::Unsigned(v)),
                }
            }
        }

        deserializer.deserialize_any(IdVisitor)
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(s) => f.write_str(s),
            Self::Integer(n) => n.fmt(f),
            Self::Unsigned(n) => n.fmt(f),
        }
    }
}

pub(super) fn positive<'de, D: Deserializer<'de>>(input: D) -> Result<f64, D::Error> {
    let number = match Value::deserialize(input)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    };
    number
        .filter(|n| n.is_finite() && *n > 0.0)
        .ok_or_else(|| D::Error::custom("amount must be finite and positive"))
}

pub(super) struct Payments {
    pub(super) issued: NaiveDate,
    pub(super) last: Option<NaiveDate>,
    balance: PreciseSum,
}

pub(super) fn paid_invoices<'a>(
    invoices: impl Iterator<Item = (&'a Id, NaiveDate, f64)>,
    receipts: &[Receipt],
    mut record: impl FnMut(NaiveDate, &Receipt) -> Result<(), String>,
) -> Result<BTreeMap<&'a Id, Payments>, String> {
    let mut payments = BTreeMap::new();
    for (id, issued, amount) in invoices {
        if let Id::Text(label) = id {
            name(label)?;
        }
        // Include the invoice in the sum. Rounding receipts first can hide an overpayment.
        let mut balance = PreciseSum::default();
        balance.add(-amount, "invoice balance")?;
        let entry = Payments {
            issued,
            last: None,
            balance,
        };
        if payments.insert(id, entry).is_some() {
            return Err(format!("duplicate paid invoice {id}"));
        }
    }
    if payments.is_empty() || receipts.is_empty() {
        return Err("supply paid invoices and their receipts".into());
    }
    for receipt in receipts {
        let payment = payments
            .get_mut(&receipt.invoice)
            .ok_or_else(|| format!("unknown invoice {}", receipt.invoice))?;
        if receipt.received_on < payment.issued {
            return Err(format!("receipt predates invoice {}", receipt.invoice));
        }
        payment.balance.add(receipt.amount, "invoice balance")?;
        payment.last = payment.last.max(Some(receipt.received_on));
        record(payment.issued, receipt)?;
    }
    for (id, payment) in &payments {
        if payment.last.is_none() {
            return Err(format!("no payment for invoice {id}"));
        }
        if !payment.balance.abs_below(0.005, "invoice balance")? {
            return Err(format!("invoice {id} was not paid to the cent"));
        }
    }
    Ok(payments)
}

/// Measure the share collected in each calendar month after issue.
/// Supply fully paid invoices and their individual receipts, including instalments.
pub fn collection_profile_from_history(config: &str) -> Result<Vec<f64>, String> {
    #[derive(Deserialize)]
    struct Sale {
        invoice: Id,
        #[serde(deserialize_with = "date")]
        issued_on: NaiveDate,
        #[serde(deserialize_with = "positive")]
        amount: f64,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        invoices: Vec<Sale>,
        receipts: Vec<Receipt>,
    }
    let input: Input = parse(config)?;
    let mut months = Vec::<PreciseSum>::new();
    let invoices = input
        .invoices
        .iter()
        .map(|i| (&i.invoice, i.issued_on, i.amount));
    paid_invoices(invoices, &input.receipts, |issued, receipt| {
        let lag = (ordinal(receipt.received_on) - ordinal(issued)) as usize;
        if lag >= months.len() {
            months.resize_with(lag + 1, PreciseSum::default);
        }
        months[lag].add(receipt.amount, "monthly receipts")
    })?;
    let mut shares: Vec<_> = months.iter().map(PreciseSum::total).collect();
    let total = precise_sum(shares.iter().copied(), "total receipts")?;
    for share in &mut shares {
        *share /= total;
    }
    Ok(shares)
}
