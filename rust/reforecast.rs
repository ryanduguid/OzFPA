//! Roll the forecast through consecutive reconciled weeks and replace only predicted receipts.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, Days, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::inputs::{Config, Flow, Recurrence, Scenario, name, non_null, parse, parse_date};
use crate::receivables::{Id, Ledger, Prediction};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Actual {
    receipts: f64,
    disbursements: f64,
    ending_cash: f64,
}

#[derive(Deserialize)]
struct Input {
    forecast: Config,
    actuals_by_week: BTreeMap<String, Actual>,
    #[serde(deserialize_with = "non_null")]
    predicted: Vec<Prediction>,
    #[serde(flatten)]
    ledger: Ledger,
}

/// The original invoice order followed by newly opened invoices.
#[derive(Debug, Serialize)]
pub struct InvoiceChange {
    pub invoice: Id,
    pub customer: String,
    pub amount_before: Option<f64>,
    pub amount_after: Option<f64>,
    pub expected_before: Option<NaiveDate>,
    pub expected_after: Option<NaiveDate>,
    pub change: &'static str,
}

/// The replacement forecast, its invoice placements and the movement by invoice.
#[derive(Debug, Serialize)]
pub struct Reforecast {
    pub config: Config,
    pub receivables: Vec<Prediction>,
    pub changes: Vec<InvoiceChange>,
}

fn close(
    cfg: &Config,
    mut start: NaiveDate,
    actuals: &BTreeMap<String, Actual>,
) -> Result<(NaiveDate, f64), String> {
    if actuals.is_empty() || actuals.len() > cfg.weeks {
        return Err("supply one or more closed weeks inside the forecast".into());
    }
    let mut balance = cfg.opening_cash;
    for (label, row) in actuals {
        if parse_date(label)? != start {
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
        start = start
            .checked_add_days(Days::new(7))
            .filter(|d| d.year() <= 9999)
            .ok_or("rolled window outside calendar")?;
    }
    Ok((start, balance))
}

// Equal scheduled receipts can coexist. Consume the first exact match for
// each placed invoice and preserve the order of all other receipts.
fn remove_predictions(
    cfg: &mut Config,
    old: &[Prediction],
    start: NaiveDate,
) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    let mut needed = BTreeMap::new();
    for row in old {
        row.validate_previous(start, cfg.weeks)?;
        let id = row.invoice.invoice.to_string();
        if !ids.insert(id.clone()) {
            return Err(format!("duplicate previous invoice {id}"));
        }
        if let Some(flow) = row.flow() {
            needed
                .entry((flow.name, flow.amount.to_bits(), flow.start_week))
                .or_insert_with(Vec::new)
                .push(id);
        }
    }
    cfg.receipts.retain(|flow| {
        if flow.recurrence != Recurrence::Once || flow.end_week.is_some() {
            return true;
        }
        let key = (flow.name.clone(), flow.amount.to_bits(), flow.start_week);
        needed.get_mut(&key).and_then(Vec::pop).is_none()
    });
    if let Some(id) = needed.values().flatten().next() {
        return Err(format!("missing predicted receipt for invoice {id}"));
    }
    Ok(())
}

fn roll(flows: &mut Vec<Flow>, closed: u64) {
    flows.retain_mut(|flow| {
        if flow.start_week > closed {
            flow.start_week -= closed;
        } else {
            flow.start_week = match flow.recurrence {
                Recurrence::Once => return false,
                Recurrence::Biweekly => 2 - (closed - flow.start_week) % 2,
                _ => 1,
            };
        }
        // Calendar recurrences still use the original anchor date.
        if let Some(end) = &mut flow.end_week {
            *end = end.saturating_sub(closed);
            return *end >= flow.start_week;
        }
        true
    });
}

fn change(old: Option<&Prediction>, new: Option<&Prediction>) -> InvoiceChange {
    let current = &new
        .or(old)
        .expect("invoice in at least one forecast")
        .invoice;
    let change = match (old, new) {
        (_, None) => "paid",
        (None, Some(_)) => "new",
        (Some(a), Some(b))
            if a.invoice.amount == b.invoice.amount && a.expected_on == b.expected_on =>
        {
            "unchanged"
        }
        _ => "changed",
    };
    InvoiceChange {
        invoice: current.invoice.clone(),
        customer: current.customer.clone(),
        amount_before: old.map(|r| r.invoice.amount),
        amount_after: new.map(|r| r.invoice.amount),
        expected_before: old.and_then(|r| r.expected_on),
        expected_after: new.and_then(|r| r.expected_on),
        change,
    }
}

fn changes(
    old: &[Prediction],
    new: &[Prediction],
    paid: &BTreeSet<String>,
) -> Result<Vec<InvoiceChange>, String> {
    let mut by_id: BTreeMap<_, _> = new
        .iter()
        .map(|r| (r.invoice.invoice.to_string(), r))
        .collect();
    let mut rows = Vec::new();
    for row in old {
        let id = row.invoice.invoice.to_string();
        let now = by_id.remove(&id);
        if now.is_none() && !paid.contains(&id) {
            return Err(format!("previous invoice {id} is neither open nor paid"));
        }
        rows.push(change(Some(row), now));
    }
    for row in new {
        if by_id.contains_key(&row.invoice.invoice.to_string()) {
            rows.push(change(None, Some(row)));
        }
    }
    Ok(rows)
}

/// Reconcile closed weeks, roll scheduled flows and place open invoices again.
/// The input includes the old forecast, its predicted invoice rows, actuals
/// keyed by week start and the updated invoice and receipt history.
pub fn reforecast_from_actuals(config: &str) -> Result<Reforecast, String> {
    let input: Input = parse(config)?;
    let mut cfg = input.forecast;
    cfg.validate()?;
    let start = cfg.window_start.ok_or("reforecast needs window_start")?;
    for flow in cfg.receipts.iter_mut().chain(&mut cfg.disbursements) {
        flow.name = name(&flow.name)?.into();
    }
    cfg.project(&Scenario::default())?;
    let (next, balance) = close(&cfg, start, &input.actuals_by_week)?;
    remove_predictions(&mut cfg, &input.predicted, start)?;
    let closed = input.actuals_by_week.len() as u64;
    roll(&mut cfg.receipts, closed);
    roll(&mut cfg.disbursements, closed);
    let (receivables, paid) = input.ledger.predict(next, cfg.weeks)?;
    let changes = changes(&input.predicted, &receivables, &paid)?;
    cfg.window_start = Some(next);
    cfg.opening_cash = balance;
    cfg.receipts
        .extend(receivables.iter().filter_map(Prediction::flow));
    cfg.project(&Scenario::default())?;
    Ok(Reforecast {
        config: cfg,
        receivables,
        changes,
    })
}
