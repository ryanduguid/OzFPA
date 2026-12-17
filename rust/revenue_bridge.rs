// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! Keep unexplained ledger differences separate from operating assumptions.
use bigdecimal::BigDecimal;
use num_bigint::BigInt;
use serde_json::{Value as Json, json};
use yaml_serde::{Mapping, Value};

use super::{FIELDS, calculate, decimal_digit, formatted};
use crate::cash_inputs::{Check, bounded, document, fields, rows, text};

fn service(row: &Value) -> Check<Mapping> {
    fields(
        row,
        &[
            "service",
            "evidence",
            "prior_units",
            "current_units",
            "prior_price",
            "current_price",
        ],
    )?;
    text(row, "evidence")?;
    let mut line = Mapping::new();
    line.insert("line".into(), text(row, "service")?.into());
    for field in FIELDS {
        let raw = text(row, field)?;
        let (units, places) = raw.split_once('.').unwrap_or((raw, ""));
        // The shared calculation validates the digits and sign.
        if units.chars().count() > 15 || places.chars().count() > 6 {
            return Err("Use at most 15 whole digits and 6 decimal places");
        }
        line.insert(field.into(), row[field].clone());
    }
    Ok(line)
}

fn model_amount(cents: &BigInt) -> BigDecimal {
    formatted(cents).parse().expect("signed decimal cents")
}

/// Compare service revenue to independently supplied opening and closing ledger totals.
/// Prices and units must be non-negative strings with up to 6 decimal places.
/// Ledger amounts are signed strings with at most 2 places. Each service needs evidence.
///
/// # Errors
/// Rejects malformed records, duplicate services and a zero total of prior units.
pub fn revenue_bridge(input: &str) -> Result<Json, String> {
    let doc = document(input)?;
    fields(&doc, &["rows", "prior_ledger", "current_ledger"])?;
    let ledger = |name| {
        bounded(
            &text(&doc, name)?
                .chars()
                .map(decimal_digit)
                .collect::<String>(),
            15,
        )
    };
    let prior = ledger("prior_ledger")?;
    let current = ledger("current_ledger")?;
    let records = rows(&doc, "rows")?;
    let lines = records.iter().map(service).collect::<Check<Vec<_>>>()?;
    let bridge = calculate(&lines)?;
    let prior_total: BigInt = bridge.lines.iter().map(|line| &line.prior_cents).sum();
    let scale = current
        .fractional_digit_count()
        .max(prior.fractional_digit_count());
    let observed = (&current - &prior).with_scale(scale);
    let opening = (prior - model_amount(&prior_total)).with_scale(2);
    let closing = (current - model_amount(&(&prior_total + &bridge.total_cents))).with_scale(2);
    let details = bridge
        .lines
        .iter()
        .zip(records)
        .map(|(line, row)| {
            let mut detail = json!(line);
            detail.as_object_mut().unwrap().remove("line");
            detail["service"] = json!(line.line);
            detail["evidence"] = json!(row["evidence"]);
            detail
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "observed":observed.to_plain_string(),
        "volume":formatted(&bridge.volume_cents),"mix":formatted(&bridge.mix_cents),
        "price":formatted(&bridge.price_cents),"residual":(&closing-&opening).to_plain_string(),
        "prior_ledger_difference":opening.to_plain_string(),"current_ledger_difference":closing.to_plain_string(),
        "details":details,
        "method":format!("{} Residual is unexplained, not an inferred cause.",bridge.method)
    }))
}
