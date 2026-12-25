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

struct ScheduleTable {
    start: Date,
    offsets: Vec<usize>,
    bals: Vec<i128>,
    rmq: Vec<Vec<i128>>,
    day_pos: Option<Vec<usize>>,
}

impl ScheduleTable {
    const DAY_LOOKUP_LIMIT: usize = 65_536;

    fn new(opening: i128, start: Date, end: Date, ledger: &Ledger) -> Self {
        let mut offsets = Vec::with_capacity(ledger.len());
        let mut bals = Vec::with_capacity(ledger.len());
        let mut balance = opening;
        for (&day, &net) in ledger {
            balance += net;
            offsets.push(usize::try_from((day - start).get_days()).expect("date in window"));
            bals.push(balance);
        }
        let n = bals.len();
        let levels = (usize::BITS - n.leading_zeros()) as usize;
        let mut rmq = Vec::with_capacity(levels);
        rmq.push(bals.clone());
        for level in 1..levels {
            let step = 1 << (level - 1);
            let len = n - (1 << level) + 1;
            let prev = &rmq[level - 1];
            rmq.push((0..len).map(|i| prev[i].min(prev[i + step])).collect());
        }
        let span = usize::try_from((end - start).get_days()).expect("valid window") + 1;
        let day_pos = (span <= Self::DAY_LOOKUP_LIMIT).then(|| {
            let mut lookup = Vec::with_capacity(span);
            let mut idx = 0;
            for off in 0..span {
                while idx < n && offsets[idx] < off {
                    idx += 1;
                }
                lookup.push(idx);
            }
            lookup
        });
        Self {
            start,
            offsets,
            bals,
            rmq,
            day_pos,
        }
    }

    fn offset(&self, day: Date) -> usize {
        usize::try_from((day - self.start).get_days()).expect("date in window")
    }

    fn pos(&self, off: usize) -> usize {
        match &self.day_pos {
            Some(lookup) => lookup[off],
            None => self.offsets.partition_point(|&d| d < off),
        }
    }

    fn min_range(&self, lo: usize, hi: usize) -> i128 {
        let level = (usize::BITS - 1 - (hi - lo).leading_zeros()) as usize;
        self.rmq[level][lo].min(self.rmq[level][hi - (1 << level)])
    }
}

fn gain(before_cents: i128, after_cents: i128, before: f64, after: f64) -> f64 {
    const EXACT_CENT_LIMIT: u128 = 1_u128 << 50;
    if before_cents.unsigned_abs().max(after_cents.unsigned_abs()) <= EXACT_CENT_LIMIT {
        dollars(after_cents - before_cents)
    } else {
        format!("{:.2}", after - before)
            .parse()
            .expect("finite gain")
    }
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
        table: &ScheduleTable,
        account: &Account,
        days: u32,
        before_cents: i128,
        changes: &mut Vec<(usize, i128)>,
    ) -> i128 {
        changes.clear();
        for invoice in &account.invoices {
            let moved = (invoice.expected - i64::from(days).days())
                .max(invoice.due)
                .max(self.window_start);
            if moved == invoice.expected || invoice.cents == 0 {
                continue;
            }
            if invoice.expected <= self.window_end {
                changes.push((table.offset(invoice.expected), -invoice.cents));
            }
            if moved <= self.window_end {
                changes.push((table.offset(moved), invoice.cents));
            }
        }
        if changes.is_empty() {
            return before_cents;
        }
        changes.sort_unstable_by_key(|&(off, _)| off);
        let mut cursor = 0;
        let mut running = 0_i128;
        let mut low = i128::MAX;
        let mut i = 0;
        while i < changes.len() {
            let off = changes[i].0;
            let mut delta = changes[i].1;
            i += 1;
            while i < changes.len() && changes[i].0 == off {
                delta += changes[i].1;
                i += 1;
            }
            if delta == 0 {
                continue;
            }
            let pos = table.pos(off);
            if cursor < pos {
                low = low.min(table.min_range(cursor, pos) + running);
            }
            running += delta;
            if pos == table.offsets.len() || table.offsets[pos] != off {
                low = low.min(table.bals[pos - 1] + running);
            }
            cursor = pos;
        }
        if cursor < table.offsets.len() {
            low = low.min(table.min_range(cursor, table.offsets.len()) + running);
        }
        low
    }
}

/// Read a dated cash schedule and compare the effect of collecting each debtor
/// sooner. Receipts cannot move before their due date or the first day.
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
    let (ledger, ranked) = input.schedule()?;
    let table = ScheduleTable::new(opening, input.window_start, input.window_end, &ledger);
    let before_cents = table.min_range(0, table.offsets.len());
    let before = dollars(before_cents);
    let debtors = ranked
        .iter()
        .map(|(name, account)| account.summary(name))
        .collect();
    let mut levers = Vec::new();
    let mut changes = Vec::new();
    for &days in &input.days_sooner {
        let first = levers.len();
        for (debtor, account) in &ranked {
            let after_cents =
                input.shifted_floor(&table, account, days, before_cents, &mut changes);
            let after = if after_cents == before_cents {
                before
            } else {
                dollars(after_cents)
            };
            levers.push(Collection {
                debtor: (*debtor).into(),
                days_sooner: days,
                floor_before: before,
                floor_after: after,
                gain: gain(before_cents, after_cents, before, after),
            });
        }
        levers[first..].sort_by(|a, b| b.gain.total_cmp(&a.gain));
    }
    Ok(Collections { debtors, levers })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_post(ledger: &mut Ledger, start: Date, date: Date, change: i128) {
        let net = ledger.entry(date).or_default();
        *net += change;
        if *net == 0 && date != start {
            ledger.remove(&date);
        }
    }

    fn reference_floor(opening: i128, ledger: &Ledger) -> i128 {
        let mut balance = opening;
        ledger
            .values()
            .map(|net| {
                balance += net;
                balance
            })
            .min()
            .unwrap()
    }

    fn reference_shifted_floor(
        input: &Input,
        ledger: &mut Ledger,
        opening: i128,
        account: &Account,
        days: u32,
        before_cents: i128,
    ) -> i128 {
        let mut changes = Vec::new();
        for invoice in &account.invoices {
            let moved = (invoice.expected - i64::from(days).days())
                .max(invoice.due)
                .max(input.window_start);
            if moved == invoice.expected || invoice.cents == 0 {
                continue;
            }
            if invoice.expected <= input.window_end {
                changes.push((invoice.expected, -invoice.cents));
            }
            if moved <= input.window_end {
                changes.push((moved, invoice.cents));
            }
        }
        if changes.is_empty() {
            return before_cents;
        }
        for &(date, change) in &changes {
            reference_post(ledger, input.window_start, date, change);
        }
        let low = reference_floor(opening, ledger);
        for (date, change) in changes {
            reference_post(ledger, input.window_start, date, -change);
        }
        low
    }

    #[test]
    fn rmq_matches_reference_across_phantom_dates_cancels_and_huge_spans() {
        let configs = [
            r#"
opening_cash: 100
window_start: 2026-01-01
window_end: 2026-01-20
events:
  - {id: bill, date: 2026-01-05, receipts: 0, payments: 150}
  - {id: a1, date: 2026-01-10, receipts: 80, payments: 0}
  - {id: a2, date: 2026-01-15, receipts: 80, payments: 0}
  - {id: a3, date: 2026-01-25, receipts: 40, payments: 0}
  - {id: fixed, date: 2026-01-12, receipts: 10, payments: 0}
receivables:
  - {id: a1, debtor: A, due_date: 2026-01-01}
  - {id: a2, debtor: A, due_date: 2026-01-10}
  - {id: a3, debtor: A, due_date: 2026-01-12}
  - {id: fixed, debtor: NoMove, due_date: 2026-01-12}
days_sooner: [3, 5, 7, 15]
"#,
            r#"
opening_cash: 500
window_start: 0001-01-01
window_end: 0300-12-31
events:
  - {id: bill, date: 0100-06-01, receipts: 0, payments: 600}
  - {id: inv1, date: 0100-06-15, receipts: 200, payments: 0}
  - {id: inv2, date: 0200-01-10, receipts: 100, payments: 0}
receivables:
  - {id: inv1, debtor: Long, due_date: 0100-05-01}
  - {id: inv2, debtor: Long, due_date: 0200-01-01}
days_sooner: [5, 20, 45]
"#,
            r#"
opening_cash: 100
window_start: 2026-01-01
window_end: 2026-01-10
events:
  - {id: bill, date: 2026-01-03, receipts: 0, payments: 120}
  - {id: c1, date: 2026-01-06, receipts: 50, payments: 0}
  - {id: c2, date: 2026-01-09, receipts: 50, payments: 0}
receivables:
  - {id: c1, debtor: Cancel, due_date: 2026-01-03}
  - {id: c2, debtor: Cancel, due_date: 2026-01-06}
days_sooner: [3]
"#,
        ];
        for cfg in configs {
            let input: Input = parse(cfg).unwrap();
            let opening = cents(input.opening_cash).unwrap();
            let (mut ledger, ranked) = input.schedule().unwrap();
            let table = ScheduleTable::new(opening, input.window_start, input.window_end, &ledger);
            let before_cents = reference_floor(opening, &ledger);
            assert_eq!(table.min_range(0, table.offsets.len()), before_cents);
            let mut changes = Vec::new();
            for &days in &input.days_sooner {
                for (_, account) in &ranked {
                    let got =
                        input.shifted_floor(&table, account, days, before_cents, &mut changes);
                    let want = reference_shifted_floor(
                        &input,
                        &mut ledger,
                        opening,
                        account,
                        days,
                        before_cents,
                    );
                    assert_eq!(got, want, "days={days}");
                }
            }
        }
    }

    #[test]
    fn gain_uses_exact_cents_and_falls_back_beyond_limit() {
        assert_eq!(gain(100, 250, 1.0, 2.5), 1.5);
        let huge = (1_i128 << 50) + 100;
        let before = dollars(huge);
        let after = dollars(huge + 500);
        let want: f64 = format!("{:.2}", after - before).parse().unwrap();
        assert_eq!(gain(huge, huge + 500, before, after), want);
    }
}
