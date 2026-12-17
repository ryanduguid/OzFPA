//! Opening invoices and approved plans. Credits change the cash schedule only.
use std::collections::{BTreeMap, BTreeSet};

use bigdecimal::{BigDecimal, Zero};
use chrono::NaiveDate;
use indexmap::IndexMap;
use serde_json::{Value as Json, json};
use yaml_serde::Value;

use crate::cash_inputs::{Check, day, document, fields, money, rows, text};

const INVOICE: &[&str] = &[
    "id",
    "original",
    "settled",
    "outstanding",
    "due_date",
    "expected_date",
    "disputed",
    "apply_to",
    "evidence",
];

struct Line<'a> {
    row: &'a Value,
    supplier: Option<&'a str>,
    original: BigDecimal,
    outstanding: BigDecimal,
    disputed: BigDecimal,
    net: BigDecimal,
}

type Book<'a> = IndexMap<&'a str, Line<'a>>;

fn settlement(original: &BigDecimal, settled: &BigDecimal) -> Check<()> {
    let zero = BigDecimal::zero();
    if settled < original.min(&zero) || settled > original.max(&zero) {
        return Err("Settlement must have the original sign and stay within the original");
    }
    Ok(())
}

fn validate(row: &Value, cutoff: NaiveDate) -> Check<Line<'_>> {
    let original = money(row, "original")?;
    let settled = money(row, "settled")?;
    let outstanding = money(row, "outstanding")?;
    let disputed = money(row, "disputed")?;
    if &original - &settled != outstanding {
        return Err("Original less settled does not equal outstanding");
    }
    if disputed < 0 || disputed > outstanding.abs() {
        return Err("Disputed balance exceeds outstanding");
    }
    settlement(&original, &settled)?;
    text(row, "evidence")?;
    day(row, "due_date")?;
    if day(row, "expected_date")? <= cutoff && !outstanding.is_zero() {
        return Err("Outstanding cash needs an expected date after cutoff");
    }
    Ok(Line {
        row,
        original,
        net: outstanding.clone(),
        outstanding,
        disputed,
        supplier: None,
    })
}

fn book<'a>(input: &'a Value, cutoff: NaiveDate, payable: bool) -> Check<Book<'a>> {
    let mut keys = INVOICE.to_vec();
    if payable {
        keys.push("supplier_id");
    }
    let mut book = Book::new();
    let mut balance = BigDecimal::zero();
    for row in rows(input, "invoices")? {
        fields(row, &keys)?;
        let id = text(row, "id")?;
        let mut line = validate(row, cutoff)?;
        if payable {
            line.supplier = Some(text(row, "supplier_id")?);
        }
        balance += &line.outstanding;
        if book.insert(id, line).is_some() {
            return Err("Invoice IDs must be unique");
        }
    }
    if balance != money(input, "control_balance")? {
        return Err("Outstanding invoice book does not equal the ledger control");
    }
    allocate(&mut book)?;
    Ok(book)
}

fn allocate(book: &mut Book<'_>) -> Check<()> {
    for i in 0..book.len() {
        let credit = &book[i];
        let target = credit.row["apply_to"]
            .as_str()
            .ok_or("Expected a credit target or empty text")?;
        if target.is_empty() {
            continue;
        }
        let invoice = book.get(target).ok_or("Credit target is unknown")?;
        if credit.original >= 0 || invoice.original <= 0 || invoice.supplier != credit.supplier {
            return Err("Credits require a positive invoice from the same supplier");
        }
        let cash = &invoice.net + &credit.outstanding;
        if cash < 0 {
            return Err("Credit allocations exceed the target invoice");
        }
        if !credit.disputed.is_zero() || invoice.disputed > cash {
            return Err("Credit allocations cannot absorb disputed amounts");
        }
        book[target].net = cash;
        book[i].net = BigDecimal::zero();
    }
    Ok(())
}

fn ledger(book: &Book<'_>) -> Json {
    book.iter()
        .map(|(id, line)| {
            (
                (*id).to_owned(),
                Json::String(line.outstanding.to_plain_string()),
            )
        })
        .collect()
}

/// Reconcile opening receivables and apply only the supplied credit links.
///
/// # Errors
/// Returns an error if the invoices, dates, allocations or control do not agree.
pub fn invoice_cash(input: &str) -> Check<Json> {
    let doc = document(input)?;
    fields(&doc, &["cutoff", "control_balance", "invoices"])?;
    let book = book(&doc, day(&doc, "cutoff")?, false)?;
    let cash = book
        .iter()
        .filter(|(_, line)| !line.net.is_zero())
        .map(|(key, line)| {
            json!({
                "invoice_id": key, "expected_date": line.row["expected_date"],
                "amount": line.net.to_plain_string(), "disputed": line.disputed.to_plain_string(),
                "evidence": line.row["evidence"],
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "control_balance": money(&doc, "control_balance")?.to_plain_string(),
        "ledger_outstanding": ledger(&book), "cash": cash,
        "policy": "Opening book cash only. Do not add these invoices again through projected sales."
    }))
}

fn payment(row: &Value, cutoff: NaiveDate, seen: &mut BTreeSet<String>) -> Check<BigDecimal> {
    fields(
        row,
        &["id", "invoice_id", "date", "amount", "approved", "evidence"],
    )?;
    if !seen.insert(text(row, "id")?.to_owned()) {
        return Err("Payment IDs must be unique");
    }
    text(row, "evidence")?;
    if row["approved"].as_bool() != Some(true) || day(row, "date")? <= cutoff {
        return Err("Payments need approval and a date after cutoff");
    }
    let value = money(row, "amount")?;
    if value <= 0 {
        return Err("Payments must be positive");
    }
    Ok(value)
}

fn planned(book: &Book<'_>, doc: &Value, cutoff: NaiveDate) -> Check<(Vec<Json>, BigDecimal)> {
    let mut seen = BTreeSet::new();
    let mut paid = BTreeMap::<&str, BigDecimal>::new();
    let mut payments = Vec::new();
    let mut total = BigDecimal::zero();
    for row in rows(doc, "payment_plan")? {
        let value = payment(row, cutoff, &mut seen)?;
        let key = text(row, "invoice_id")?;
        let line = book
            .get(key)
            .filter(|l| l.net > 0)
            .ok_or("Expected an outstanding invoice")?;
        *paid.entry(key).or_default() += &value;
        total += value;
        let mut item = json!(row);
        item["supplier_id"] = json!(line.supplier);
        payments.push(item);
    }
    for (id, line) in book {
        if line.net < 0 {
            return Err("Unallocated supplier credits need a separate decision");
        }
        if !line.net.is_zero() && paid.get(id) != Some(&line.net) {
            return Err("Payment plans must cover each net outstanding invoice exactly");
        }
    }
    Ok((payments, total))
}

/// Reconcile an AUD supplier book and its proposed payments without executing them.
///
/// # Errors
/// Returns an error for an incomplete book, cross-supplier allocation or missing
/// approval, or if a plan does not cover each outstanding invoice exactly.
pub fn supplier_cash(input: &str) -> Check<Json> {
    let doc = document(input)?;
    let mut result = supplier_plan(&doc)?;
    result["source_sha256"] = json!(crate::depreciation_json::sha256(input.as_bytes()));
    Ok(result)
}

pub(super) fn supplier_plan(doc: &Value) -> Check<Json> {
    fields(
        doc,
        &[
            "schema_version",
            "entity",
            "currency",
            "cutoff",
            "control_balance",
            "invoices",
            "payment_plan",
        ],
    )?;
    if doc["schema_version"] != "supplier-cash.v1" || doc["currency"] != "AUD" {
        return Err("Expected supplier-cash.v1 in AUD");
    }
    let entity = text(doc, "entity")?;
    let cutoff = day(doc, "cutoff")?;
    let book = book(doc, cutoff, true)?;
    if book.is_empty() {
        return Err("A non-empty supplier population is required");
    }
    let (payments, total) = planned(&book, doc, cutoff)?;
    Ok(json!({
        "schema_version": "supplier-cash-result.v1", "entity": entity, "currency": "AUD",
        "cutoff": cutoff, "control_balance": money(doc, "control_balance")?.to_plain_string(),
        "ledger_outstanding": ledger(&book), "payments": payments,
        "payment_total": total.to_plain_string(), "invoice_evidence": doc["invoices"],
        "scope": "Supplied opening payables and planning approvals only. No payment is executed. Settled includes cash and applied credits; do not add this book again as new purchases."
    }))
}
