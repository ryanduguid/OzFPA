//! Measure collection timing and predict outstanding receipts from settled invoices.

use std::collections::{BTreeMap, BTreeSet};

use caseless::default_case_fold_str;
use jiff::civil::Date;
use serde::{Deserialize, Deserializer, Serialize};
use yaml_serde::Value;

use crate::inputs::{
    Flow, Recurrence, date, horizon, iso_date, name, non_null, parse, parse_date, space,
};

#[path = "receivables_id.rs"]
mod id;

pub use id::{Id, collection_profile_from_history};
use id::{paid_invoices, positive};

pub(crate) const MIN_SAMPLE: usize = 6;
pub(crate) const FALLBACK: &str = "insufficient_conditional_history";

/// An invoice and its original extra columns. Open amounts are the balances still owed.
#[derive(Debug, Deserialize, Serialize)]
pub struct Invoice {
    pub invoice: Id,
    pub customer: String,
    #[serde(deserialize_with = "date")]
    pub issued_on: Date,
    #[serde(deserialize_with = "positive")]
    pub amount: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Invoice {
    fn due(&self) -> Result<Date, String> {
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
    pub(crate) received_on: Date,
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
    window_start: Date,
    #[serde(default = "horizon")]
    weeks: usize,
    #[serde(flatten)]
    ledger: Ledger,
}

/// Paid invoices fully cleared before the opening date inform the estimates.
#[derive(Debug, Serialize)]
pub struct PaidHistory {
    pub paid_history_cutoff: Date,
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
    pub expected_on: Option<Date>,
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
    fn history(&self, start: Date) -> Result<History, String> {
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
            let days = i64::from((cleared - anchor).get_days());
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
        start: Date,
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
                .yesterday()
                .ok()
                .filter(|d| d.year() > 0)
                .ok_or("history cutoff outside calendar")?,
            eligible_paid_count: history.all.len(),
            excluded_future_clearances: self.invoices.len() - history.all.len(),
        };
        let mut seen = BTreeSet::new();
        let mut rows = Vec::with_capacity(self.open_invoices.len());
        for invoice in self.open_invoices {
            validate_open_invoice(&invoice, &history.paid, &mut seen)?;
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

fn validate_open_invoice(
    invoice: &Invoice,
    paid: &BTreeSet<String>,
    seen: &mut BTreeSet<String>,
) -> Result<(), String> {
    let id = invoice.invoice.to_string();
    name(&id)?;
    if paid.contains(&id) || !seen.insert(id.clone()) {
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
    Ok(())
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
    fn place(&self, invoice: Invoice, start: Date, weeks: usize) -> Result<Prediction, String> {
        let age = i64::from((start - invoice.issued_on).get_days());
        let age_days = u64::try_from(age)
            .map_err(|_| format!("invoice {} was issued after window_start", invoice.invoice))?;
        let threshold = if self.by_due {
            i64::from((start - invoice.due()?).get_days())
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
        start: Date,
        weeks: usize,
    ) -> Result<(Option<Date>, Option<usize>), String> {
        let enough = self.sample_size >= MIN_SAMPLE;
        let delay = if let Some(overdue) = self.days_overdue {
            if self.days_to_pay.is_some()
                || self.days_late.is_some() != enough
                || self.fallback_reason.as_deref() != (!enough).then_some(FALLBACK)
                || overdue != i64::from((start - self.invoice.due()?).get_days())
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
        let expected = crate::calendar::add_days(
            start,
            i64::try_from(delay).map_err(|_| "expected payment outside calendar")?,
        )
        .filter(|d| d.year() <= 9999)
        .ok_or("expected payment outside calendar")?;
        let week = (delay / 7 + 1) as usize;
        Ok((Some(expected), (week <= weeks).then_some(week)))
    }

    pub(crate) fn validate_previous(&self, start: Date, weeks: usize) -> Result<(), String> {
        let id = self.invoice.invoice.to_string();
        name(&id)?;
        name(&self.invoice.customer)?;
        let age = i64::from((start - self.invoice.issued_on).get_days());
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
