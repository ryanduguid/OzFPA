//! Measure collection timing and predict outstanding receipts from settled invoices.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use caseless::default_case_fold_str;
use chrono::{Datelike, Days, NaiveDate};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use yaml_serde::Value;

use crate::capital::{PreciseSum, precise_sum};
use crate::inputs::{
    Flow, Recurrence, date, horizon, iso_date, name, non_null, parse, parse_date, space,
};
use crate::monthly::ordinal;

pub(crate) const MIN_SAMPLE: usize = 6;
pub(crate) const FALLBACK: &str = "insufficient_conditional_history";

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

impl Invoice {
    fn due(&self) -> Result<NaiveDate, String> {
        let date = self
            .extra
            .get("due_on")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("invoice {} needs a due_on date", self.invoice))?;
        let due = parse_date(date).map_err(|e| format!("invoice {} due_on: {e}", self.invoice))?;
        if due < self.issued_on {
            return Err(format!(
                "invoice {} has due_on before issued_on",
                self.invoice
            ));
        }
        Ok(due)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    pub(crate) invoice: Id,
    #[serde(deserialize_with = "date")]
    pub(crate) received_on: NaiveDate,
    #[serde(deserialize_with = "positive")]
    pub(crate) amount: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ledger {
    #[serde(deserialize_with = "non_null")]
    pub(crate) invoices: Vec<Invoice>,
    #[serde(deserialize_with = "non_null")]
    pub(crate) receipts: Vec<Receipt>,
    #[serde(deserialize_with = "non_null")]
    pub(crate) open_invoices: Vec<Invoice>,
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

/// Paid invoices fully cleared before the opening date inform the estimates.
#[derive(Debug, Serialize)]
pub struct PaidHistory {
    pub paid_history_cutoff: NaiveDate,
    pub eligible_paid_count: usize,
    pub excluded_future_clearances: usize,
}

/// One open invoice, even when there is too little history or payment falls outside the window.
#[derive(Debug, Deserialize)]
pub struct Prediction {
    #[serde(flatten)]
    pub invoice: Invoice,
    pub age_days: u64,
    pub basis: String,
    pub sample_size: usize,
    pub percentile: Option<u8>,
    pub days_to_pay: Option<u64>,
    #[serde(default, deserialize_with = "overdue")]
    pub days_overdue: Option<i64>,
    pub days_late: Option<i64>,
    pub fallback_reason: Option<String>,
    #[serde(default, deserialize_with = "iso_date")]
    pub expected_on: Option<NaiveDate>,
    #[serde(default, deserialize_with = "Option::deserialize")]
    pub week: Option<usize>,
}

// A due-date forecast always has a signed number of days overdue, never null.
fn overdue<'de, D: Deserializer<'de>>(input: D) -> Result<Option<i64>, D::Error> {
    i64::deserialize(input).map(Some)
}

// Each model writes its own columns. Keep an explicit null for an unavailable median.
impl Serialize for Prediction {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut row = serializer.serialize_map(None)?;
        let i = &self.invoice;
        row.serialize_entry("invoice", &i.invoice)?;
        row.serialize_entry("customer", &i.customer)?;
        row.serialize_entry("issued_on", &i.issued_on)?;
        row.serialize_entry("amount", &i.amount)?;
        for (key, value) in &i.extra {
            row.serialize_entry(key, value)?;
        }
        row.serialize_entry("age_days", &self.age_days)?;
        row.serialize_entry("basis", &self.basis)?;
        row.serialize_entry("sample_size", &self.sample_size)?;
        row.serialize_entry("percentile", &self.percentile)?;
        if let Some(overdue) = self.days_overdue {
            row.serialize_entry("days_overdue", &overdue)?;
            row.serialize_entry("days_late", &self.days_late)?;
            row.serialize_entry("fallback_reason", &self.fallback_reason)?;
        } else {
            row.serialize_entry("days_to_pay", &self.days_to_pay)?;
        }
        row.serialize_entry("expected_on", &self.expected_on)?;
        row.serialize_entry("week", &self.week)?;
        row.end()
    }
}
/// All open invoices and only the receipt flows inside the forecast.
#[derive(Debug, Serialize)]
pub struct Predictions {
    #[serde(flatten)]
    pub history: PaidHistory,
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
    by_due: bool,
    all: Vec<i64>,
    customers: BTreeMap<String, Vec<i64>>,
    paid: BTreeSet<String>,
}

fn check_names<'a>(customers: impl Iterator<Item = &'a String>) -> Result<(), String> {
    let mut spellings = BTreeMap::new();
    for customer in customers {
        let words = name(customer)?
            .split(space)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        let key = default_case_fold_str(&words.join(" "));
        if spellings
            .insert(key, customer)
            .is_some_and(|old| old != customer)
        {
            return Err("customer names differ only in case or spacing".into());
        }
    }
    Ok(())
}

impl Ledger {
    fn history(&self, start: NaiveDate) -> Result<History, String> {
        let invoices = self
            .invoices
            .iter()
            .map(|i| (&i.invoice, i.issued_on, i.amount));
        let payments = paid_invoices(invoices, &self.receipts, |_, _| Ok(()))?;
        let mut history = History {
            by_due: self.invoices.iter().any(|i| i.extra.contains_key("due_on")),
            ..History::default()
        };
        let mut excluded = Vec::new();
        for invoice in &self.invoices {
            name(&invoice.customer)?;
            if !history.paid.insert(invoice.invoice.to_string()) {
                return Err(format!("duplicate paid invoice {}", invoice.invoice));
            }
            let payment = &payments[&invoice.invoice];
            let anchor = if history.by_due {
                invoice.due()?
            } else {
                payment.issued
            };
            let cleared = payment.last.expect("checked paid invoice");
            if cleared >= start {
                excluded.push(&invoice.invoice);
                continue;
            }
            let days = (cleared - anchor).num_days();
            history.all.push(days);
            history
                .customers
                .entry(invoice.customer.clone())
                .or_default()
                .push(days);
        }
        // Check printed IDs across the full ledger before allowing later clearances to stay open.
        for id in excluded {
            history.paid.remove(&id.to_string());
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
    ) -> Result<(Predictions, BTreeSet<String>), String> {
        if weeks == 0 {
            return Err("weeks must be positive".into());
        }
        let history = self.history(start)?;
        check_names(
            history
                .customers
                .keys()
                .chain(self.open_invoices.iter().map(|i| &i.customer)),
        )?;
        let counts = PaidHistory {
            paid_history_cutoff: start
                .pred_opt()
                .filter(|d| d.year() > 0)
                .ok_or("history cutoff outside calendar")?,
            eligible_paid_count: history.all.len(),
            excluded_future_clearances: self.invoices.len() - history.all.len(),
        };
        let mut seen = BTreeSet::new();
        let mut rows = Vec::with_capacity(self.open_invoices.len());
        for invoice in self.open_invoices {
            let id = invoice.invoice.to_string();
            name(&id)?;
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
                        | "days_overdue"
                        | "days_late"
                        | "fallback_reason"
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
        let receipts = rows.iter().filter_map(Prediction::flow).collect();
        Ok((
            Predictions {
                receivables: rows,
                receipts,
                history: counts,
            },
            history.paid,
        ))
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

fn comparable(sorted: &[i64], age: i64) -> &[i64] {
    &sorted[sorted.partition_point(|&days| days < age)..]
}

impl History {
    fn place(
        &self,
        invoice: Invoice,
        start: NaiveDate,
        weeks: usize,
    ) -> Result<Prediction, String> {
        let age = (start - invoice.issued_on).num_days();
        let age_days = u64::try_from(age)
            .map_err(|_| format!("invoice {} was issued after window_start", invoice.invoice))?;
        let threshold = if self.by_due {
            (start - invoice.due()?).num_days()
        } else {
            age
        };
        let own = self
            .customers
            .get(&invoice.customer)
            .map_or(&[][..], |days| comparable(days, threshold));
        let (basis, sample) = if own.len() >= MIN_SAMPLE {
            ("customer", own)
        } else {
            ("all customers", comparable(&self.all, threshold))
        };
        let sample_size = sample.len();
        // The nearest-rank median is the earlier of the 2 middle dates.
        let median = (sample_size >= MIN_SAMPLE).then(|| sample[(sample_size - 1) / 2]);
        let mut row = Prediction {
            days_to_pay: median.filter(|_| !self.by_due).map(|days| days as u64),
            days_overdue: self.by_due.then_some(threshold),
            days_late: median.filter(|_| self.by_due),
            fallback_reason: (self.by_due && median.is_none()).then(|| FALLBACK.into()),
            invoice,
            age_days,
            basis: if median.is_some() { basis } else { "none" }.into(),
            sample_size,
            percentile: median.map(|_| 50),
            expected_on: None,
            week: None,
        };
        (row.expected_on, row.week) = row.placement(start, weeks)?;
        Ok(row)
    }
}

impl Prediction {
    fn placement(
        &self,
        start: NaiveDate,
        weeks: usize,
    ) -> Result<(Option<NaiveDate>, Option<usize>), String> {
        let enough = self.sample_size >= MIN_SAMPLE;
        let delay = if let Some(overdue) = self.days_overdue {
            if self.days_to_pay.is_some()
                || self.days_late.is_some() != enough
                || self.fallback_reason.as_deref() != (!enough).then_some(FALLBACK)
                || overdue != (start - self.invoice.due()?).num_days()
            {
                return Err("inconsistent due-date forecast".into());
            }
            // Without a median, use the later of the due date and the first day.
            self.days_late
                .unwrap_or(overdue.max(0))
                .checked_sub(overdue)
                .and_then(|n| u64::try_from(n).ok())
                .ok_or("invalid days late for payment window")?
        } else {
            if self.days_late.is_some()
                || self.fallback_reason.is_some()
                || self.days_to_pay.is_some() != enough
            {
                return Err("inconsistent issue-date forecast".into());
            }
            let Some(days) = self.days_to_pay else {
                return Ok((None, None));
            };
            days.checked_sub(self.age_days)
                .ok_or("payment before window")?
        };
        let expected = start
            .checked_add_days(Days::new(delay))
            .filter(|d| d.year() <= 9999)
            .ok_or("expected payment outside calendar")?;
        let week = (delay / 7 + 1) as usize;
        Ok((Some(expected), (week <= weeks).then_some(week)))
    }

    pub(crate) fn validate_previous(&self, start: NaiveDate, weeks: usize) -> Result<(), String> {
        let id = self.invoice.invoice.to_string();
        name(&id)?;
        name(&self.invoice.customer)?;
        let age = (start - self.invoice.issued_on).num_days();
        let valid = if self.sample_size >= MIN_SAMPLE {
            matches!(self.basis.as_str(), "customer" | "all customers")
                && self.percentile == Some(50)
        } else {
            self.basis == "none" && self.percentile.is_none()
        };
        if !valid
            || u64::try_from(age) != Ok(self.age_days)
            || self.placement(start, weeks)? != (self.expected_on, self.week)
        {
            return Err(format!("inconsistent previous prediction for invoice {id}"));
        }
        Ok(())
    }

    pub(crate) fn flow(&self) -> Option<Flow> {
        let week = self.week?;
        let id = &self.invoice.invoice;
        let customer = &self.invoice.customer;
        let source = if self.basis == "customer" {
            customer.as_str()
        } else {
            "all customers"
        };
        let label = match (self.days_overdue, self.days_late) {
            (None, _) => format!(
                "{id} {customer}: {} days, the median of {} paid invoices from {source} that took {} days or more",
                self.days_to_pay?, self.sample_size, self.age_days
            ),
            (Some(overdue), Some(days)) => format!(
                "{id} {customer}: {days} days late, the median of {} paid invoices from {source} with lateness >= {overdue} days",
                self.sample_size
            ),
            (Some(_), None) => format!(
                "{id} {customer}: due-date fallback ({FALLBACK}; due {})",
                self.invoice.extra["due_on"].as_str()?
            ),
        };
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
    Ok(input.ledger.predict(input.window_start, input.weeks)?.0)
}
