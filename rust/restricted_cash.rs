//! Reconcile restricted cash separately from the available balance.
use std::collections::BTreeSet;

use bigdecimal::{BigDecimal, Zero};
use serde_json::{Value as Json, json};
use yaml_serde::Value;

use crate::cash_inputs::{Check, day, document, fields, money, rows, text};

fn amount(row: &Value, key: &str) -> Check<BigDecimal> {
    let value = money(row, key)?;
    if value < 0 {
        return Err("Cash inputs must be non-negative");
    }
    Ok(value)
}

fn fund_amounts<'a>(
    row: &'a Value,
    seen: &mut BTreeSet<&'a str>,
) -> Check<(BigDecimal, BigDecimal, BigDecimal, BigDecimal)> {
    fields(
        row,
        &[
            "id",
            "opening_restricted",
            "receipts",
            "spend",
            "renewal_date",
            "restriction_evidence",
            "allocation_evidence",
        ],
    )?;
    if !seen.insert(text(row, "id")?) {
        return Err("Fund IDs must be unique");
    }
    text(row, "restriction_evidence")?;
    text(row, "allocation_evidence")?;
    day(row, "renewal_date")?;
    let start = amount(row, "opening_restricted")?;
    let received = amount(row, "receipts")?;
    let paid = amount(row, "spend")?;
    let balance = &start + &received - &paid;
    if balance < 0 {
        return Err("Fund spend exceeds the supplied restricted cash allocation");
    }
    Ok((start, received, paid, balance))
}

/// Calculate spendable cash under explicit fund restrictions and allocations.
///
/// # Errors
/// Returns an error for an incomplete fund record, a negative input or an
/// allocation that would spend more than is available to that fund.
pub fn restricted_cash(input: &str) -> Check<Json> {
    let doc = document(input)?;
    fields(
        &doc,
        &[
            "currency",
            "opening_cash",
            "general_receipts",
            "general_spend",
            "funds",
        ],
    )?;
    if doc["currency"] != "AUD" {
        return Err("Expected one AUD planning case");
    }
    let opening = amount(&doc, "opening_cash")?;
    let mut receipts = amount(&doc, "general_receipts")?;
    let mut spend = amount(&doc, "general_spend")?;
    let mut initial = BigDecimal::zero();
    let mut restricted = BigDecimal::zero();
    let mut seen = BTreeSet::new();
    let mut funds = Vec::new();
    for row in rows(&doc, "funds")? {
        let (start, received, paid, balance) = fund_amounts(row, &mut seen)?;
        initial += start;
        receipts += received;
        spend += paid;
        restricted += &balance;
        let mut fund = json!(row);
        fund["closing_restricted"] = json!(balance.to_plain_string());
        funds.push(fund);
    }
    if initial > opening {
        return Err("Opening restricted allocations exceed total opening cash");
    }
    let closing = &opening + &receipts - &spend;
    Ok(json!({
        "currency": "AUD", "opening_cash": opening.to_plain_string(),
        "receipts": receipts.to_plain_string(), "spend": spend.to_plain_string(),
        "closing_cash": closing.to_plain_string(), "restricted_allocation": restricted.to_plain_string(),
        "available_under_assumptions": (&closing - &restricted).to_plain_string(),
        "funds": funds, "status": if closing < restricted {"SHORTFALL"} else {"RECONCILED"},
        "scope": "Cash planning under supplied restrictions. No revenue recognition or acquittal conclusion."
    }))
}
