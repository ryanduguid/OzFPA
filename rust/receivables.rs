//! Measure collection timing and predict outstanding receipts from settled invoices.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use caseless::default_case_fold_str;
use chrono::{Datelike, Days, NaiveDate};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use yaml_serde::Value;

use crate::capital::{PreciseSum, precise_sum};
use crate::inputs::{Flow, Recurrence, date, horizon, iso_date, name, non_null, parse, space};
use crate::monthly::ordinal;

const MIN_SAMPLE: usize = 6;

/// Preserve the original invoice label in reports, including leading zeroes in text.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(untagged)]
pub enum Id {
    Text(String),
    Integer(i64),
    Unsigned(u64),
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

fn positive<'de, D: Deserializer<'de>>(input: D) -> Result<f64, D::Error> {
    let number = match Value::deserialize(input)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    };
    number
        .filter(|n| n.is_finite() && *n > 0.0)
        .ok_or_else(|| D::Error::custom("amount must be finite and positive"))
}

/// An invoice and its original extra columns. Open amounts are the balances still owed.
#[derive(Debug, Deserialize, Serialize)]
pub struct Invoice {
    pub invoice: Id,
    pub customer: String,
    #[serde(deserialize_with = "date")]
    pub issued_on: NaiveDate,
    #[serde(deserialize_with = "positive")]
    pub amount: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    invoice: Id,
    #[serde(deserialize_with = "date")]
    received_on: NaiveDate,
    #[serde(deserialize_with = "positive")]
    amount: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ledger {
    #[serde(deserialize_with = "non_null")]
    invoices: Vec<Invoice>,
    #[serde(deserialize_with = "non_null")]
    receipts: Vec<Receipt>,
    #[serde(deserialize_with = "non_null")]
    open_invoices: Vec<Invoice>,
}

#[derive(Deserialize)]
struct Input {
    #[serde(deserialize_with = "date")]
    window_start: NaiveDate,
    #[serde(default = "horizon")]
    weeks: usize,
    #[serde(flatten)]
    ledger: Ledger,
}

/// One open invoice, even when there is too little history or payment falls outside the window.
#[derive(Debug, Deserialize, Serialize)]
pub struct Prediction {
    #[serde(flatten)]
    pub invoice: Invoice,
    pub age_days: u64,
    pub basis: String,
    pub sample_size: usize,
    pub percentile: Option<u8>,
    pub days_to_pay: Option<u64>,
    #[serde(deserialize_with = "iso_date")]
    pub expected_on: Option<NaiveDate>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub week: Option<usize>,
}

/// All open invoices and only the receipt flows inside the forecast.
#[derive(Debug, Serialize)]
pub struct Predictions {
    pub receivables: Vec<Prediction>,
    pub receipts: Vec<Flow>,
}

struct Payments {
    issued: NaiveDate,
    last: Option<NaiveDate>,
    balance: PreciseSum,
}

fn paid_invoices<'a>(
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

#[derive(Default)]
struct History {
    all: Vec<u64>,
    customers: BTreeMap<String, Vec<u64>>,
    paid: BTreeSet<String>,
}

fn check_names(invoices: &[Invoice], open: &[Invoice]) -> Result<(), String> {
    let mut spellings = BTreeMap::new();
    for row in invoices.iter().chain(open) {
        name(&row.invoice.to_string())?;
        let words = name(&row.customer)?
            .split(space)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        let key = default_case_fold_str(&words.join(" "));
        if spellings
            .insert(key, &row.customer)
            .is_some_and(|old| old != &row.customer)
        {
            return Err("customer names differ only in case or spacing".into());
        }
    }
    Ok(())
}

impl Ledger {
    fn history(&self) -> Result<History, String> {
        let invoices = self
            .invoices
            .iter()
            .map(|i| (&i.invoice, i.issued_on, i.amount));
        let payments = paid_invoices(invoices, &self.receipts, |_, _| Ok(()))?;
        let mut history = History::default();
        for invoice in &self.invoices {
            if !history.paid.insert(invoice.invoice.to_string()) {
                return Err(format!("duplicate paid invoice {}", invoice.invoice));
            }
            let payment = &payments[&invoice.invoice];
            let days =
                (payment.last.expect("checked paid invoice") - payment.issued).num_days() as u64;
            history.all.push(days);
            history
                .customers
                .entry(invoice.customer.clone())
                .or_default()
                .push(days);
        }
        history.all.sort_unstable();
        for days in history.customers.values_mut() {
            days.sort_unstable();
        }
        Ok(history)
    }

    pub fn predict(
        self,
        start: NaiveDate,
        weeks: usize,
    ) -> Result<(Vec<Prediction>, BTreeSet<String>), String> {
        if weeks == 0 {
            return Err("weeks must be positive".into());
        }
        check_names(&self.invoices, &self.open_invoices)?;
        let history = self.history()?;
        let mut seen = BTreeSet::new();
        let mut rows = Vec::with_capacity(self.open_invoices.len());
        for invoice in self.open_invoices {
            let id = invoice.invoice.to_string();
            if history.paid.contains(&id) || !seen.insert(id.clone()) {
                return Err(format!("duplicate or already paid open invoice {id}"));
            }
            for (key, value) in &invoice.extra {
                if matches!(
                    key.as_str(),
                    "age_days"
                        | "basis"
                        | "sample_size"
                        | "percentile"
                        | "days_to_pay"
                        | "expected_on"
                        | "week"
                ) {
                    return Err(format!("open invoice already has {key}"));
                }
                if !json_value(value) {
                    return Err(format!("cannot preserve invoice column {key} in JSON"));
                }
            }
            rows.push(history.place(invoice, start, weeks)?);
        }
        Ok((rows, history.paid))
    }
}

fn json_value(value: &Value) -> bool {
    match value {
        Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
        Value::Mapping(m) => m.iter().all(|(k, v)| k.is_string() && json_value(v)),
        Value::Sequence(items) => items.iter().all(json_value),
        _ => true,
    }
}

fn comparable(sorted: &[u64], age: u64) -> &[u64] {
    &sorted[sorted.partition_point(|&days| days < age)..]
}

fn placement(
    issued: NaiveDate,
    days: u64,
    age: u64,
    weeks: usize,
) -> Result<(NaiveDate, Option<usize>), String> {
    let expected = issued
        .checked_add_days(Days::new(days))
        .filter(|d| d.year() <= 9999)
        .ok_or("expected payment outside calendar")?;
    let week = (days.checked_sub(age).ok_or("payment before window")? / 7 + 1) as usize;
    Ok((expected, (week <= weeks).then_some(week)))
}

impl History {
    fn place(
        &self,
        invoice: Invoice,
        start: NaiveDate,
        weeks: usize,
    ) -> Result<Prediction, String> {
        let age_days = u64::try_from((start - invoice.issued_on).num_days())
            .map_err(|_| format!("invoice {} was issued after window_start", invoice.invoice))?;
        let own = self
            .customers
            .get(&invoice.customer)
            .map_or(&[][..], |days| comparable(days, age_days));
        let (basis, sample) = if own.len() >= MIN_SAMPLE {
            ("customer", own)
        } else {
            ("all customers", comparable(&self.all, age_days))
        };
        let sample_size = sample.len();
        let mut row = Prediction {
            invoice,
            age_days,
            basis: "none".into(),
            sample_size,
            percentile: None,
            days_to_pay: None,
            expected_on: None,
            week: None,
        };
        if sample_size >= MIN_SAMPLE {
            // The nearest-rank median is the earlier of the 2 middle dates.
            let days = sample[(sample_size - 1) / 2];
            let (expected, week) = placement(row.invoice.issued_on, days, age_days, weeks)?;
            row.basis = basis.into();
            row.percentile = Some(50);
            row.days_to_pay = Some(days);
            row.expected_on = Some(expected);
            row.week = week;
        }
        Ok(row)
    }
}

impl Prediction {
    pub(crate) fn validate_previous(&self, start: NaiveDate, weeks: usize) -> Result<(), String> {
        let id = self.invoice.invoice.to_string();
        name(&id)?;
        name(&self.invoice.customer)?;
        let age = (start - self.invoice.issued_on).num_days();
        let valid = if let Some(days) = self.days_to_pay {
            let (expected, week) = placement(self.invoice.issued_on, days, self.age_days, weeks)?;
            self.sample_size >= MIN_SAMPLE
                && matches!(self.basis.as_str(), "customer" | "all customers")
                && self.percentile == Some(50)
                && self.expected_on == Some(expected)
                && self.week == week
        } else {
            self.sample_size < MIN_SAMPLE
                && self.basis == "none"
                && self.percentile.is_none()
                && self.expected_on.is_none()
                && self.week.is_none()
        };
        if !valid || u64::try_from(age) != Ok(self.age_days) {
            return Err(format!("inconsistent previous prediction for invoice {id}"));
        }
        Ok(())
    }

    pub(crate) fn flow(&self) -> Option<Flow> {
        let week = self.week?;
        let days = self.days_to_pay?;
        let customer = &self.invoice.customer;
        let source = if self.basis == "customer" {
            customer.as_str()
        } else {
            "all customers"
        };
        let label = format!(
            "{} {customer}: {days} days, the median of {} paid invoices from {source} that took {} days or more",
            self.invoice.invoice, self.sample_size, self.age_days
        );
        Some(Flow {
            name: label.trim_matches(space).into(),
            amount: self.invoice.amount,
            start_week: week as u64,
            end_week: None,
            recurrence: Recurrence::Once,
            anchor_date: None,
        })
    }
}

/// Place open invoices using comparable payment histories. Each paid invoice
/// contributes one observation regardless of how many instalments it took.
pub fn predicted_receipts(config: &str) -> Result<Predictions, String> {
    let input: Input = parse(config)?;
    let (receivables, _) = input.ledger.predict(input.window_start, input.weeks)?;
    let receipts = receivables.iter().filter_map(Prediction::flow).collect();
    Ok(Predictions {
        receivables,
        receipts,
    })
}
