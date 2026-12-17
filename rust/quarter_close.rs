//! Four successive cutoffs for one fictional quarter of known invoices.
use std::collections::{BTreeMap, BTreeSet};

use bigdecimal::{BigDecimal, Zero};
use chrono::{Datelike, Months, NaiveDate};
use indexmap::IndexMap;
use serde_json::{Value as Json, json};
use yaml_serde::Value;

use crate::{
    cash_inputs::{Check, bounded, day, document, fields, rows, text},
    inputs::parse_date,
    invoice_cash::{invoice_cash, supplier_plan},
};

fn amount(row: &Value, key: &str) -> Check<BigDecimal> {
    bounded(text(row, key)?, 12)
}

fn following(end: NaiveDate) -> Check<NaiveDate> {
    end.succ_opt()
        .filter(|d| d.day() == 1)
        .and_then(|d| d.checked_add_months(Months::new(1)))
        .and_then(|d| d.pred_opt())
        .filter(|d| d.year() <= 9999)
        .ok_or("Expected a month end with a valid next month")
}

fn cutoffs(doc: &Value) -> Check<Vec<NaiveDate>> {
    let controls = doc["controls"]
        .as_mapping()
        .ok_or("Expected monthly controls")?;
    let plans = doc["plans"].as_mapping().ok_or("Expected dated plans")?;
    if controls.len() != 4 || plans.len() != 4 {
        return Err("Opening and three month-end controls and plans are required");
    }
    let mut dates = Vec::new();
    for key in controls.keys() {
        let date = parse_date(key.as_str().ok_or("Invalid cutoff")?)?;
        if !plans.contains_key(key) {
            return Err("Controls and plans must have matching cutoffs");
        }
        dates.push(date);
    }
    dates.sort();
    for pair in dates.windows(2) {
        if following(pair[0])? != pair[1] {
            return Err("Month ends must be consecutive");
        }
    }
    Ok(dates)
}

struct Entry<'a> {
    id: &'a str,
    counterparty: &'a str,
    evidence: &'a str,
    payable: bool,
    issue: NaiveDate,
    due: NaiveDate,
    amount: BigDecimal,
    target: &'a str,
}

type Entries<'a> = IndexMap<&'a str, Entry<'a>>;

fn document_entry(row: &Value) -> Check<Entry<'_>> {
    fields(
        row,
        &[
            "id",
            "book",
            "counterparty",
            "date",
            "due_date",
            "amount",
            "apply_to",
            "evidence",
        ],
    )?;
    Ok(Entry {
        id: text(row, "id")?,
        counterparty: text(row, "counterparty")?,
        evidence: text(row, "evidence")?,
        payable: match text(row, "book")? {
            "AR" => false,
            "AP" => true,
            _ => return Err("Expected AR or AP"),
        },
        issue: day(row, "date")?,
        due: day(row, "due_date")?,
        amount: amount(row, "amount")?,
        target: row["apply_to"]
            .as_str()
            .ok_or("Expected a credit target or empty text")?,
    })
}

fn invoices(doc: &Value, end: NaiveDate) -> Check<Entries<'_>> {
    let mut entries = Entries::new();
    for row in rows(doc, "documents")? {
        let entry = document_entry(row)?;
        if entry.issue > end || entry.amount.is_zero() || entries.insert(entry.id, entry).is_some()
        {
            return Err("Expected unique, non-zero documents issued by quarter end");
        }
    }
    validate_credits(&entries)?;
    Ok(entries)
}

fn validate_credits(entries: &Entries<'_>) -> Check<()> {
    for entry in entries.values() {
        if entry.target.is_empty() && entry.amount > 0 {
            continue;
        }
        let invoice = entries
            .get(entry.target)
            .ok_or("A credit needs its invoice")?;
        if entry.amount > 0
            || invoice.amount < 0
            || entry.payable != invoice.payable
            || entry.counterparty != invoice.counterparty
            || invoice.issue > entry.issue
        {
            return Err(
                "A credit must link to an issued invoice in the same book for the same counterparty",
            );
        }
    }
    Ok(())
}

struct Settlement<'a> {
    id: &'a str,
    invoice: &'a str,
    date: NaiveDate,
    amount: BigDecimal,
}

fn settlement(row: &Value) -> Check<Settlement<'_>> {
    fields(row, &["id", "document_id", "date", "amount", "evidence"])?;
    text(row, "evidence")?;
    Ok(Settlement {
        id: text(row, "id")?,
        invoice: text(row, "document_id")?,
        date: day(row, "date")?,
        amount: amount(row, "amount")?,
    })
}

fn settlements<'a>(
    doc: &'a Value,
    entries: &Entries<'_>,
    start: NaiveDate,
    end: NaiveDate,
) -> Check<Vec<Settlement<'a>>> {
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    for row in rows(doc, "settlements")? {
        let event = settlement(row)?;
        let invoice = entries
            .get(event.invoice)
            .ok_or("Unknown settlement document")?;
        if !seen.insert(event.id)
            || event.amount <= 0
            || invoice.amount < 0
            || event.date <= start
            || event.date > end
            || event.date < invoice.issue
        {
            return Err("Expected a unique settlement of an issued invoice within the quarter");
        }
        result.push(event);
    }
    Ok(result)
}

#[derive(Default)]
struct Close<'a> {
    settled: BTreeMap<&'a str, BigDecimal>,
    settlements: BTreeSet<&'a str>,
    known: BTreeSet<&'a str>,
    cash: BigDecimal,
    equity: BigDecimal,
    ar: BigDecimal,
    ap: BigDecimal,
    overdue: Vec<Json>,
    customers: Vec<Json>,
    suppliers: Vec<Json>,
    payments: Vec<Json>,
    forecast: BTreeMap<NaiveDate, BigDecimal>,
    planned: usize,
}

impl<'a> Close<'a> {
    fn new(
        doc: &Value,
        entries: &Entries<'a>,
        events: &[Settlement<'a>],
        start: NaiveDate,
        cutoff: NaiveDate,
    ) -> Check<Self> {
        let mut close = Self {
            cash: amount(doc, "opening_cash")?,
            equity: amount(doc, "opening_equity")?,
            ..Self::default()
        };
        for item in events.iter().filter(|row| row.date <= cutoff) {
            close.settlements.insert(item.id);
            *close.settled.entry(item.invoice).or_default() += &item.amount;
            if entries[item.invoice].payable {
                close.cash -= &item.amount;
            } else {
                close.cash += &item.amount;
            }
        }
        for entry in entries.values().filter(|row| row.issue <= cutoff) {
            close.known.insert(entry.id);
            if entry.amount < 0 {
                *close.settled.entry(entry.target).or_default() -= &entry.amount;
            }
            if entry.issue > start {
                if entry.payable {
                    close.equity -= &entry.amount;
                } else {
                    close.equity += &entry.amount;
                }
            }
        }
        let key = cutoff.to_string();
        let plan = &doc["plans"][&key];
        for entry in entries.values().filter(|row| row.issue <= cutoff) {
            close.add(entry, plan, cutoff)?;
        }
        if !plan.as_mapping().is_some_and(|m| m.len() == close.planned) {
            return Err("Plans must name exactly the outstanding invoices");
        }
        close.verify(&doc["controls"][&key])?;
        Ok(close)
    }

    fn expected(
        &mut self,
        entry: &Entry<'_>,
        plan: &Value,
        cutoff: NaiveDate,
        remaining: &BigDecimal,
    ) -> Check<NaiveDate> {
        if remaining.is_zero() {
            return Ok(entry.due);
        }
        self.planned += 1;
        let date = day(plan, entry.id)?;
        if entry.due < cutoff {
            self.overdue
                .push(json!({"id":entry.id,"amount":remaining.to_plain_string(),
                    "document_date":entry.issue,"due_date":entry.due,
                    "days_since_issue":(cutoff-entry.issue).num_days(),
                    "days_overdue":(cutoff-entry.due).num_days()}));
        }
        let change = self.forecast.entry(date).or_default();
        if entry.payable {
            *change -= remaining;
        } else {
            *change += remaining;
        }
        Ok(date)
    }

    fn add(&mut self, entry: &Entry<'_>, plan: &Value, cutoff: NaiveDate) -> Check<()> {
        let paid = if entry.amount < 0 {
            entry.amount.clone()
        } else {
            self.settled.remove(entry.id).unwrap_or_default()
        };
        let remaining = &entry.amount - &paid;
        if remaining < 0 {
            return Err("Settlements and credits exceed their invoice");
        }
        let expected = self.expected(entry, plan, cutoff, &remaining)?;
        let mut invoice = json!({
            "id":entry.id,"original":entry.amount.to_plain_string(),"settled":paid.to_plain_string(),
            "outstanding":remaining.to_plain_string(),"due_date":entry.due,
            "expected_date":expected,"disputed":"0","apply_to":entry.target,"evidence":entry.evidence
        });
        if entry.payable {
            self.ap += &remaining;
            invoice["supplier_id"] = json!(entry.counterparty);
            self.suppliers.push(invoice);
            if !remaining.is_zero() {
                self.payments.push(
                    json!({"id":format!("PLAN-{}",entry.id),"invoice_id":entry.id,
                    "date":expected,"amount":remaining.to_plain_string(),"approved":true,
                    "evidence":"Fabricated explicit quarter payment plan"}),
                );
            }
        } else {
            self.ar += &remaining;
            self.customers.push(invoice);
        }
        Ok(())
    }

    fn verify(&self, control: &Value) -> Check<()> {
        if &self.cash + &self.ar - &self.ap != self.equity {
            return Err("Trial balance does not balance");
        }
        fields(control, &["cash", "AR", "AP", "evidence"])?;
        text(control, "evidence")?;
        if amount(control, "cash")? != self.cash
            || amount(control, "AR")? != self.ar
            || amount(control, "AP")? != self.ap
        {
            return Err("Quarter balances do not match independently supplied controls");
        }
        Ok(())
    }

    fn report(self, entity: &str, cutoff: NaiveDate) -> Check<Json> {
        let ar = self.ar.to_plain_string();
        let ap = self.ap.to_plain_string();
        let customer = invoice_cash(
            &json!({"cutoff":cutoff,"control_balance":ar,"invoices":self.customers}).to_string(),
        )?;
        let supplier=supplier_plan(&document(&json!({
            "schema_version":"supplier-cash.v1","entity":entity,"currency":"AUD",
            "cutoff":cutoff,"control_balance":ap,"invoices":self.suppliers,"payment_plan":self.payments
        }).to_string())?)?;
        let horizon = following(cutoff)?;
        let mut cash = self.cash.clone();
        let mut predicted = cash.to_plain_string();
        let mut forecast = BTreeMap::new();
        for (date, change) in self.forecast {
            cash += change;
            if date <= horizon {
                predicted = cash.to_plain_string();
            }
            forecast.insert(date, cash.to_plain_string());
        }
        Ok(json!({
            "cutoff":cutoff,"balances":{"cash":self.cash.to_plain_string(),"AR":ar,"AP":ap,"equity":self.equity.to_plain_string()},
            "customer_book":customer,"supplier_book":supplier,"overdue":self.overdue,"forecast":forecast,
            "forecast_horizon":horizon,"predicted_month_end_cash":predicted,
            "known_document_ids":self.known,"settlement_ids":self.settlements
        }))
    }
}

/// Reconcile an opening position and three month ends from a fictional quarter.
///
/// # Errors
/// Returns an error for missing or inconsistent evidence, dates, credit links,
/// plans or balances. No period is returned until all four cutoffs agree.
pub fn quarter_close(input: &str) -> Check<Vec<Json>> {
    periods(&document(input)?)
}

pub(super) fn periods(doc: &Value) -> Check<Vec<Json>> {
    fields(
        doc,
        &[
            "schema_version",
            "entity",
            "currency",
            "opening_cash",
            "opening_equity",
            "documents",
            "settlements",
            "plans",
            "controls",
        ],
    )?;
    let entity = text(doc, "entity")?;
    if doc["schema_version"] != "quarter-case.v1"
        || doc["currency"] != "AUD"
        || entity.trim_start().starts_with(['=', '+', '-', '@'])
        || entity.contains(['\r', '\n', '\t'])
    {
        return Err("Expected an AUD quarter and a plain single-line entity name");
    }
    let dates = cutoffs(doc)?;
    let entries = invoices(doc, dates[3])?;
    let events = settlements(doc, &entries, dates[0], dates[3])?;
    dates
        .iter()
        .map(|&date| Close::new(doc, &entries, &events, dates[0], date)?.report(entity, date))
        .collect()
}
