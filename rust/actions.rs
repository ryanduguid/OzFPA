//! Rank the receipts and payments that could improve a particular weekly close.

use std::collections::{BTreeMap, HashSet};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::inputs::{Config, Flow, date, name, non_null, parse};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    forecast: Config,
    #[serde(deserialize_with = "invoices")]
    receivables: Vec<Invoice>,
    #[serde(deserialize_with = "non_null")]
    payables: Vec<Bill>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invoice {
    #[serde(deserialize_with = "identifier")]
    invoice: String,
    customer: String,
    amount: f64,
    #[serde(deserialize_with = "date")]
    due_on: NaiveDate,
    week: Option<usize>,
}

fn invoices<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Vec<Invoice>, D::Error> {
    use serde::de::Error;
    // Keep the short form strict, including when its optional week is omitted.
    // A complete predicted row can also carry the original invoice columns.
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Row {
        Simple(Invoice),
        Predicted(crate::Prediction),
    }
    non_null::<Vec<Row>, _>(input)?
        .into_iter()
        .map(|row| match row {
            Row::Simple(invoice) => Ok(invoice),
            Row::Predicted(row) => {
                let invoice = row.invoice;
                let due = invoice
                    .extra
                    .get("due_on")
                    .and_then(yaml_serde::Value::as_str)
                    .ok_or_else(|| D::Error::custom("every predicted invoice needs due_on"))?;
                Ok(Invoice {
                    invoice: invoice.invoice.to_string(),
                    customer: invoice.customer,
                    amount: invoice.amount,
                    due_on: crate::inputs::parse_date(due).map_err(D::Error::custom)?,
                    week: row.week,
                })
            }
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bill {
    #[serde(deserialize_with = "identifier")]
    bill: String,
    payee: String,
    amount: f64,
    #[serde(deserialize_with = "date")]
    due_on: NaiveDate,
    week: usize,
}

fn identifier<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    crate::Id::deserialize(input).map(|id| id.to_string())
}

/// One possible improvement to the close of this week. A source can recur in
/// several weeks. Its amount can only be collected or retained once.
#[derive(Debug, Serialize)]
pub struct Action {
    pub week: usize,
    pub shortfall: f64,
    pub rank: usize,
    pub action: &'static str,
    pub amount: f64,
    pub source: String,
    pub detail: String,
}

struct Candidate {
    first: usize,
    until: usize,
    action: &'static str,
    amount: f64,
    source: String,
    detail: String,
}

// pandas sums the invoice or bill amounts within a week with compensation.
// Keep this separate from the ordinary additions used by the forecast.
#[derive(Clone, Default)]
struct Required {
    sum: crate::inputs::Sum,
    counts: BTreeMap<String, usize>,
}

impl Required {
    fn add(&mut self, amount: f64) {
        // Match Python round(float, 2) on the actual binary value, ties to even.
        *self.counts.entry(format!("{amount:.2}")).or_default() += 1;
        self.sum.add(amount);
    }
}

fn checked_totals<'a>(
    cfg: &Config,
    flows: &[Flow],
    side: &str,
    rows: impl Iterator<Item = (&'a str, &'a str, f64, Option<usize>)>,
) -> Result<Vec<f64>, String> {
    let mut names = HashSet::new();
    let mut needed = vec![Required::default(); cfg.weeks];
    for (id, party, amount, week) in rows {
        name(id)?;
        name(party)?;
        if !names.insert(id) {
            return Err(format!("duplicate {side} identifier {id}"));
        }
        if !amount.is_finite() || amount <= 0.0 {
            return Err(format!(
                "{side} amount for {id} must be finite and positive"
            ));
        }
        let Some(week) = week else { continue };
        if !(1..=cfg.weeks).contains(&week) {
            return Err(format!("{side} week for {id} outside forecast"));
        }
        needed[week - 1].add(amount);
    }
    match_flows(cfg, flows, side, needed)
}

fn match_flows(
    cfg: &Config,
    flows: &[Flow],
    side: &str,
    mut needed: Vec<Required>,
) -> Result<Vec<f64>, String> {
    let mut totals = vec![0.0; cfg.weeks];
    for flow in flows {
        let mut key = None;
        flow.post(cfg.window_start, None, cfg.weeks, |i, amount| {
            totals[i] += amount;
            if amount > 0.0 && !needed[i].counts.is_empty() {
                let key = key.get_or_insert_with(|| format!("{amount:.2}"));
                if let Some(count) = needed[i].counts.get_mut(key) {
                    *count = count.saturating_sub(1);
                }
            }
        })?;
    }
    for (i, required) in needed.iter().enumerate() {
        if !required.sum.total.is_finite() || required.sum.total > totals[i] + 0.005 {
            return Err(format!("{side} exceed the forecast in week {}", i + 1));
        }
        if let Some((amount, _)) = required.counts.iter().find(|(_, count)| **count > 0) {
            return Err(format!(
                "no remaining {side} flow of {amount} in week {}",
                i + 1
            ));
        }
    }
    Ok(totals)
}

impl Input {
    fn candidates(self, start: NaiveDate) -> Vec<Candidate> {
        let mut rows = Vec::new();
        for row in self.receivables {
            if let Some(week) = row.week
                && week > 1
                && row.due_on < start
            {
                let invoice = row.invoice;
                rows.push(Candidate {
                    first: 1,
                    until: week,
                    action: "chase",
                    amount: row.amount,
                    source: format!("receivables invoice {invoice}"),
                    detail: format!("Chase {} for invoice {invoice}, due {} and forecast to arrive in week {week}", row.customer, row.due_on),
                });
            }
        }
        for Bill {
            bill,
            payee,
            amount,
            due_on,
            week,
        } in self.payables
        {
            let days = (due_on - start).num_days();
            if days >= (7 * week) as i64 {
                let due_week = days as usize / 7 + 1;
                rows.push(Candidate {
                    first: week,
                    until: due_week,
                    action: "pay on due date",
                    amount,
                    source: format!("payables bill {bill}"),
                    detail: format!("Pay {bill} to {payee} on its due date, {due_on} (week {due_week}), not in week {week}"),
                });
            }
        }
        rows.sort_unstable_by(|a, b| {
            b.amount
                .total_cmp(&a.amount)
                .then_with(|| a.source.cmp(&b.source))
        });
        rows
    }
}

/// Return up to 3 actions per week below zero or the facility buffer.
///
/// Supply a weekly forecast with a window start, receivables and payables
/// as in the example. No payments or forecast changes are made.
///
/// ```
/// let yaml = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/rust/actions.yaml"));
/// let rows = au_fpa_pack::risk_week_actions(yaml)?;
/// assert_eq!(rows[0].source, "receivables invoice A");
/// # Ok::<(), String>(())
/// ```
pub fn risk_week_actions(config: &str) -> Result<Vec<Action>, String> {
    let input: Input = parse(config)?;
    let cfg = &input.forecast;
    cfg.validate()?;
    let start = cfg.window_start.ok_or("actions need window_start")?;
    let receipts = checked_totals(
        cfg,
        &cfg.receipts,
        "receipts",
        input
            .receivables
            .iter()
            .map(|r| (r.invoice.as_str(), r.customer.as_str(), r.amount, r.week)),
    )?;
    let payments = checked_totals(
        cfg,
        &cfg.disbursements,
        "disbursements",
        input
            .payables
            .iter()
            .map(|r| (r.bill.as_str(), r.payee.as_str(), r.amount, Some(r.week))),
    )?;
    let path = cfg.path(cfg.opening_cash, receipts, payments)?;
    let buffer = cfg.headroom_buffer;
    let candidates = input.candidates(start);
    rank(path, buffer, &candidates)
}

fn rank(
    path: Vec<crate::Week>,
    buffer: f64,
    candidates: &[Candidate],
) -> Result<Vec<Action>, String> {
    let mut rows = Vec::new();
    for w in path {
        let week = w.week;
        let shortfall = w.headroom.map_or(-w.ending_cash, |h| buffer - h);
        if !shortfall.is_finite() {
            return Err(format!("non-finite shortfall in week {week}"));
        }
        if shortfall <= 0.0 {
            continue;
        }
        let eligible = candidates
            .iter()
            .filter(|r| r.first <= week && week < r.until);
        for (i, r) in eligible.take(3).enumerate() {
            rows.push(Action {
                week,
                shortfall,
                rank: i + 1,
                action: r.action,
                amount: r.amount,
                source: r.source.clone(),
                detail: r.detail.clone(),
            });
        }
    }
    Ok(rows)
}
