//! Project receipts and costs tied to a reviewed, dated work-in-progress pack.
use std::{collections::BTreeSet, path::Path};

use jiff::civil::Date;
use serde_json::{Value as Json, json};

use crate::{
    Config, Flow,
    cash_inputs::{Check, bounded, day, document, text},
    cash13_from_config,
    depreciation_json::sha256,
    inputs::{horizon, parse_date, validate_date, window_week},
    xero_csv,
};

const COLUMNS: [&str; 5] = ["id", "date", "receipt", "payment", "evidence"];

fn cash(value: &str) -> Check<f64> {
    let decimal = bounded(value, 15)?;
    let number: f64 = value.parse().expect("bounded decimal");
    if number.to_string().parse::<bigdecimal::BigDecimal>().ok() != Some(decimal) {
        return Err("The weekly model would lose precision on this amount");
    }
    Ok(number)
}

fn movement(date: &str, receipt: &str, payment: &str, start: Date) -> Check<(Date, f64, f64)> {
    let when = parse_date(date)?;
    let (receipt, payment) = (cash(receipt)?, cash(payment)?);
    if receipt < 0.0 || payment < 0.0 || (receipt > 0.0 && payment > 0.0) {
        return Err("Expected one-sided non-negative cash assumptions");
    }
    if when < start {
        return Err("Cash assumptions precede the projection");
    }
    Ok((when, receipt, payment))
}

fn schedule(csv: &str, start: Date, cfg: &mut Config) -> Result<Vec<Json>, String> {
    let name = "cash-assumptions.csv";
    let mut records = xero_csv::records(Path::new(name), csv, true)
        .filter(|row| !row.as_ref().is_ok_and(|r| r.cells.is_empty()));
    let header = records.next().ok_or("Missing cash assumptions header")??;
    let columns = xero_csv::find_columns(&header.cells, COLUMNS, name)?;
    if header.cells.len() != COLUMNS.len() {
        return Err("Unexpected cash assumptions columns".into());
    }
    let mut seen = BTreeSet::new();
    let mut outside = Vec::new();
    for row in records {
        let row = row?;
        if row.cells.len() != COLUMNS.len() {
            return Err(format!("Invalid cash assumption at line {}", row.line));
        }
        let [id, date, receipt, payment, evidence] = columns.map(|i| row.cells[i].as_str());
        if id.trim().is_empty() || !seen.insert(id.trim().to_owned()) || evidence.trim().is_empty()
        {
            return Err("Cash assumptions need unique IDs and evidence".into());
        }
        let (when, receipt, payment) = movement(date, receipt, payment, start)?;
        if let Some(week) = window_week(when, start, cfg.weeks) {
            if receipt > 0.0 {
                cfg.receipts.push(Flow::once(id.into(), receipt, week));
            }
            if payment > 0.0 {
                cfg.disbursements.push(Flow::once(id.into(), payment, week));
            }
        } else {
            outside.push(json!({"id":id,"date":date,"receipt":receipt,"payment":payment}));
        }
    }
    Ok(outside)
}

/// Project 13 weeks of signed project cash using the supplied workpaper and CSV.
///
/// # Errors
/// Returns an error if the digest or currency differs, the dates or amounts
/// are invalid, or the weekly cash model cannot project the supplied data.
pub fn project_cash(evidence: &str, csv: &str) -> Result<Json, String> {
    let doc = document(evidence)?;
    let digest = sha256(csv.as_bytes());
    if doc["currency"] != "AUD" || text(&doc, "cash_assumptions_sha256")? != digest {
        return Err("Currency or cash assumption evidence does not match".into());
    }
    let contract = text(&doc, "contract_id")?;
    let start = day(&doc, "as_at")?
        .tomorrow()
        .ok()
        .ok_or("window_start outside calendar")?;
    validate_date(start)?;
    let mut cfg = Config {
        opening_cash: cash(text(&doc, "cash_to_date")?)?,
        weeks: horizon(),
        receipts: Vec::new(),
        disbursements: Vec::new(),
        facility_limit: None,
        opening_drawn: 0.0,
        facility_rate: None,
        headroom_buffer: 0.0,
        facility_draws: Vec::new(),
        facility_repayments: Vec::new(),
        min_cash: None,
        auto_draw: false,
        sweep_surplus: false,
        min_liquidity: None,
        window_start: None,
        notes: Vec::new(),
    };
    let outside = schedule(csv, start, &mut cfg)?;
    let forecast = cash13_from_config(&cfg, None)?;
    Ok(json!({
        "contract_id": contract, "start": start, "currency": "AUD",
        "weeks": forecast.weekly, "outside_horizon": outside, "source_sha256": digest,
        "scope":"Cumulative project receipts less payments, not an entity bank balance. Excludes unbilled and uncertified future receipts."
    }))
}
