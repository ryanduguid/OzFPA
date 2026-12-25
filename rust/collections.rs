//! Rank late receipts and move one debtor's receipts at a time.

use std::collections::{BTreeMap, BTreeSet};

use jiff::{ToSpan, civil::Date};
use serde::{Deserialize, Serialize};

use crate::dated::{Event, cents, dollars};
use crate::inputs::{Sum, date, name, non_null, parse};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    opening_cash: f64,
    #[serde(deserialize_with = "date")]
    window_start: Date,
    #[serde(deserialize_with = "date")]
    window_end: Date,
    #[serde(deserialize_with = "non_null")]
    events: Vec<Event>,
    #[serde(deserialize_with = "non_null")]
    receivables: Vec<Receivable>,
    days_sooner: Vec<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receivable {
    debtor: String,
    id: String,
    #[serde(deserialize_with = "date")]
    due_date: Date,
}

/// Debtors in descending order of amount times days late, with names breaking ties.
#[derive(Debug, Serialize)]
pub struct Debtor {
    pub debtor: String,
    pub invoices: usize,
    pub amount: f64,
    pub late_amount: f64,
    pub max_days_late: i64,
    pub weighted_days_late: f64,
}

/// The change in the lowest end-of-day balance when only this debtor moves.
#[derive(Debug, Serialize)]
pub struct Collection {
    pub debtor: String,
    pub days_sooner: u32,
    pub floor_before: f64,
    pub floor_after: f64,
    pub gain: f64,
}

#[derive(Debug, Serialize)]
pub struct Collections {
    pub debtors: Vec<Debtor>,
    pub levers: Vec<Collection>,
}

struct Invoice {
    expected: Date,
    due: Date,
    cents: i128,
}

#[derive(Default)]
struct Account {
    invoices: Vec<Invoice>,
    amount: Sum,
    late: Sum,
    amount_days: Sum,
    max_days: i64,
}

impl Account {
    fn add(&mut self, event: &Event, due: Date, cents: i128) -> Result<(), String> {
        if event.receipts <= 0.0 || event.payments != 0.0 {
            return Err(format!("{} must be a receipt only", event.id));
        }
        let days = i64::from((event.date - due).get_days().max(0));
        self.amount.add(event.receipts);
        self.late.add(if days > 0 { event.receipts } else { 0.0 });
        self.amount_days.add(event.receipts * days as f64);
        self.max_days = self.max_days.max(days);
        self.invoices.push(Invoice {
            expected: event.date,
            due,
            cents,
        });
        Ok(())
    }

    fn summary(&self, debtor: &str) -> Debtor {
        let weighted = self.amount_days.total / self.amount.total;
        Debtor {
            debtor: debtor.into(),
            invoices: self.invoices.len(),
            amount: self.amount.total,
            late_amount: self.late.total,
            max_days_late: self.max_days,
            weighted_days_late: (weighted * 100.0).round_ties_even() / 100.0,
        }
    }
}

type Ledger = BTreeMap<Date, i128>;
type Ranked<'a> = Vec<(&'a str, Account)>;

fn post(ledger: &mut Ledger, start: Date, date: Date, change: i128) {
    let net = ledger.entry(date).or_default();
    *net += change;
    if *net == 0 && date != start {
        ledger.remove(&date);
    }
}

fn floor(opening: i128, ledger: &Ledger) -> f64 {
    let mut balance = opening;
    let low = ledger
        .values()
        .map(|net| {
            balance += net;
            balance
        })
        .min()
        .unwrap();
    dollars(low)
}

impl Input {
    fn schedule(&self) -> Result<(Ledger, Ranked<'_>), String> {
        if self.window_end < self.window_start {
            return Err("window_end precedes window_start".into());
        }
        // An empty first day still has a closing balance.
        let mut ledger = BTreeMap::from([(self.window_start, 0)]);
        let mut events = BTreeMap::new();
        for event in &self.events {
            let (_, amount) = event.dated_amount(self.window_start)?;
            if event.id.is_empty() || events.insert(event.id.as_str(), (event, amount)).is_some() {
                return Err("event ids must be unique and non-empty".into());
            }
            if event.date <= self.window_end {
                *ledger.entry(event.date).or_default() += amount;
            }
        }
        let mut by_debtor = BTreeMap::<&str, Account>::new();
        for invoice in &self.receivables {
            name(&invoice.debtor)?;
            let (event, amount) = events
                .remove(invoice.id.as_str())
                .ok_or_else(|| format!("unknown or repeated receivable {}", invoice.id))?;
            by_debtor
                .entry(&invoice.debtor)
                .or_default()
                .add(event, invoice.due_date, amount)?;
        }
        let mut ranked: Vec<_> = by_debtor.into_iter().collect();
        ranked.sort_by(|a, b| b.1.amount_days.total.total_cmp(&a.1.amount_days.total));
        Ok((ledger, ranked))
    }

    fn shifted_floor(
        &self,
        ledger: &mut Ledger,
        opening: i128,
        account: &Account,
        days: u32,
        before: f64,
    ) -> f64 {
        let mut changes = Vec::new();
        for invoice in &account.invoices {
            let moved = (invoice.expected - i64::from(days).days())
                .max(invoice.due)
                .max(self.window_start)
                .min(invoice.expected);
            if moved == invoice.expected || invoice.cents == 0 {
                continue;
            }
            if invoice.expected <= self.window_end {
                changes.push((invoice.expected, -invoice.cents));
            }
            if moved <= self.window_end {
                changes.push((moved, invoice.cents));
            }
        }
        if changes.is_empty() {
            return before;
        }
        // Restore just the affected dates so each debtor starts from the same cash flows.
        for &(date, change) in &changes {
            post(ledger, self.window_start, date, change);
        }
        let low = floor(opening, ledger);
        for (date, change) in changes {
            post(ledger, self.window_start, date, -change);
        }
        low
    }
}

/// Read a dated cash schedule and compare the effect of collecting each debtor
/// sooner. Receipts cannot move before their due date or the first day, and one
/// expected by its due date does not move.
pub fn collections(config: &str) -> Result<Collections, String> {
    let input: Input = parse(config)?;
    let mut seen = BTreeSet::new();
    if input.days_sooner.is_empty()
        || input
            .days_sooner
            .iter()
            .any(|&n| !(1..=366).contains(&n) || !seen.insert(n))
    {
        return Err("days_sooner needs distinct whole days from 1 to 366".into());
    }
    let opening = cents(input.opening_cash)?;
    let (mut ledger, ranked) = input.schedule()?;
    let before = floor(opening, &ledger);
    let debtors = ranked
        .iter()
        .map(|(name, account)| account.summary(name))
        .collect();
    let mut levers = Vec::new();
    for &days in &input.days_sooner {
        let first = levers.len();
        for (debtor, account) in &ranked {
            let after = input.shifted_floor(&mut ledger, opening, account, days, before);
            levers.push(Collection {
                debtor: (*debtor).into(),
                days_sooner: days,
                floor_before: before,
                floor_after: after,
                gain: format!("{:.2}", after - before)
                    .parse()
                    .expect("finite gain"),
            });
        }
        levers[first..].sort_by(|a, b| b.gain.total_cmp(&a.gain));
    }
    Ok(Collections { debtors, levers })
}
