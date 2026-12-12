//! Read paid history as text so invoice identifiers retain their leading zeros.

use std::{collections::BTreeMap, io, path::Path};

use bigdecimal::{BigDecimal, Zero};
use chrono::NaiveDate;
use serde::Serialize;

use super::{amount, decimal, read_aged};
use crate::{
    Flow,
    inputs::{parse_date, space},
    receivables::{FALLBACK, Id, Invoice, Ledger, MIN_SAMPLE, PaidHistory, Receipt},
    xero_csv,
};

#[derive(Debug, Serialize)]
pub struct ReceivablesPrediction {
    pub mode: &'static str,
    #[serde(flatten)]
    pub history: PaidHistory,
    pub customer_predicted_count: usize,
    pub pooled_predicted_count: usize,
    pub after_window_count: usize,
    pub fallback_receipt_count: usize,
    pub fallback_receipt_amount: f64,
    pub fallback_reason: Option<&'static str>,
}

fn history_rows<const N: usize, T>(
    path: &Path,
    fields: [&str; N],
    read: &mut impl FnMut(&Path) -> io::Result<String>,
    parse: impl Fn([&str; N]) -> Result<T, &'static str>,
) -> Result<Vec<T>, String> {
    let text = read(path).map_err(|error| xero_csv::file_error(path, error))?;
    let rows = xero_csv::parse(path, &text, true)?;
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    let (header, body) = rows
        .split_first()
        .ok_or_else(|| format!("{name} is empty"))?;
    let mut columns = [0; N];
    for (index, field) in fields.iter().enumerate() {
        let mut matches = header
            .cells
            .iter()
            .enumerate()
            .filter(|(_, value)| value.trim_matches(space) == *field);
        columns[index] = matches
            .next()
            .ok_or_else(|| format!("{name} needs a {field} column"))?
            .0;
        if matches.next().is_some() {
            return Err(format!("{name} has multiple {field} columns"));
        }
    }
    let mut parsed = Vec::with_capacity(body.len());
    for row in body {
        if row
            .cells
            .iter()
            .all(|value| value.trim_matches(space).is_empty())
        {
            continue;
        }
        if row.cells.len() != header.cells.len() {
            return Err(format!(
                "{name} line {}: {} fields under {} headings",
                row.line,
                row.cells.len(),
                header.cells.len()
            ));
        }
        let cells = columns.map(|i| row.cells[i].trim_matches(space));
        parsed.push(parse(cells).map_err(|err| format!("{name} line {}: {err}", row.line))?);
    }
    Ok(parsed)
}

fn positive(value: &str) -> Result<f64, &'static str> {
    value
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
        .ok_or("amount must be finite and positive")
}

fn invoice(id: &str, customer: &str, issued_on: NaiveDate, due: NaiveDate, amount: f64) -> Invoice {
    Invoice {
        invoice: Id::Text(id.into()),
        customer: customer.into(),
        issued_on,
        amount,
        extra: BTreeMap::from([("due_on".into(), due.to_string().into())]),
    }
}

pub(super) fn predict(
    open: &Path,
    paid: &Path,
    received: &Path,
    start: NaiveDate,
    weeks: usize,
    read: &mut impl FnMut(&Path) -> io::Result<String>,
    assumptions: &mut Vec<String>,
) -> Result<(Vec<Flow>, ReceivablesPrediction), String> {
    let mut open_invoices = Vec::new();
    let count = read_aged(open, true, read, |customer, id, due, issued, value| {
        open_invoices.push(invoice(
            id,
            customer,
            issued.expect("required invoice date"),
            due,
            value,
        ));
    })?;
    let invoices = history_rows(
        paid,
        ["invoice", "customer", "issued_on", "due_on", "amount"],
        read,
        |[id, customer, issued, due, value]| {
            Ok(invoice(
                id,
                customer,
                parse_date(issued)?,
                parse_date(due)?,
                positive(value)?,
            ))
        },
    )?;
    let receipts = history_rows(
        received,
        ["invoice", "received_on", "amount"],
        read,
        |[id, date, value]| {
            Ok(Receipt {
                invoice: Id::Text(id.into()),
                received_on: parse_date(date)?,
                amount: positive(value)?,
            })
        },
    )?;
    let (prediction, _) = Ledger {
        invoices,
        receipts,
        open_invoices,
    }
    .predict(start, weeks)?;
    let mut customer = 0;
    let mut pooled = 0;
    let mut fallback = 0;
    let mut after = 0;
    let mut total = BigDecimal::zero();
    for row in &prediction.receivables {
        if row.week.is_none() {
            after += 1;
        }
        if row.fallback_reason.is_some() {
            fallback += 1;
            total += decimal(row.invoice.amount);
        } else if row.basis == "customer" {
            customer += 1;
        } else {
            pooled += 1;
        }
    }
    let fallback_amount = amount(&total, "fallback receipts total")?;
    let cutoff = prediction.history.paid_history_cutoff;
    let excluded = prediction.history.excluded_future_clearances;
    assumptions.push(format!(
        "Of the {count} receivables (predicted from completed-payment history by conditional days-late \
         median; excludes unpaid/censored historical invoices): {customer} from \
         customer history, {pooled} from pooled history, \
         {fallback} due-date fallback ({fallback_amount:.2}) and \
         {after} expected after week {weeks} left out."
    ));
    if fallback > 0 {
        assumptions.push(format!(
            "Receivables fallback assumption ({FALLBACK}): \
             {fallback} invoice(s) totalling {fallback_amount:.2} \
             lacked {MIN_SAMPLE} conditional paid observations and are placed on their due date (or week 1 if already \
             overdue) as a cashflow assumption rather than a statistical prediction."
        ));
    }
    if excluded > 0 {
        assumptions.push(format!(
            "Paid-history cutoff ({cutoff}): {excluded} paid invoice(s) fully cleared after \
             {cutoff} were excluded from training history."
        ));
    }
    Ok((
        prediction.receipts,
        ReceivablesPrediction {
            mode: "days_late",
            history: prediction.history,
            customer_predicted_count: customer,
            pooled_predicted_count: pooled,
            after_window_count: after,
            fallback_receipt_count: fallback,
            fallback_receipt_amount: fallback_amount,
            fallback_reason: (fallback > 0).then_some(FALLBACK),
        },
    ))
}
