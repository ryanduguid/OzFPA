// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! Print the 2 fictional Lumbridge workpapers using the native calculators.
use au_fpa_pack::{invoice_cash, revenue_bridge};
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let invoices = include_str!("lumbridge-services/models/generated/invoice-book.json");
    let ledger = include_str!("lumbridge-services/models/generated/revenue-bridge.json");
    let pack = json!({
        "invoice_book":invoice_cash(invoices)?,
        "revenue_bridge":revenue_bridge(ledger)?
    });
    println!("{}", serde_json::to_string_pretty(&pack)?);
    Ok(())
}
