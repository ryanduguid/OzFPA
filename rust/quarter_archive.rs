//! One self-contained close pack. Publish it only after all periods score.
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    io::{Cursor, Write},
    path::Path,
};

use bigdecimal::{BigDecimal, ToPrimitive, Zero};
use serde_json::{Value as Json, json};
use yaml_serde::Value;
use zip::{ZipWriter, write::SimpleFileOptions};

use crate::{
    cash_inputs::{document, text},
    cash13_exports::save_new,
    depreciation_json::sha256,
    python_text::float_text,
    quarter_close::periods,
    score::score,
    snapshot::snapshot_text,
};

type Pack = ZipWriter<Cursor<Vec<u8>>>;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn add(pack: &mut Pack, name: &str, contents: &str) -> Result<()> {
    pack.start_file(name, SimpleFileOptions::default())?;
    pack.write_all(contents.as_bytes())?;
    Ok(())
}

fn balance(row: &Json, key: &str) -> Result<BigDecimal> {
    // Input amounts are bounded before aggregation. The sum may have another digit.
    let amount = row[key].as_str().ok_or("Expected quarter amount")?;
    Ok(amount.parse()?)
}

fn add_json(pack: &mut Pack, name: &str, value: &Json) -> Result<()> {
    pack.start_file(name, SimpleFileOptions::default())?;
    serde_json::to_writer_pretty(pack, value)?;
    Ok(())
}

fn split(value: &BigDecimal) -> (String, String) {
    if value < &BigDecimal::zero() {
        ("0".into(), (-value).to_plain_string())
    } else if value.is_zero() {
        let zero = value.to_plain_string();
        (zero.clone(), zero)
    } else {
        (value.to_plain_string(), "0".into())
    }
}

const ACCOUNTS: [(&str, &str, &str, &str); 4] = [
    ("090", "Assets", "Bank", "cash"),
    ("620", "Assets", "Receivables", "AR"),
    ("800", "Liabilities", "Payables", "AP"),
    ("900", "Equity", "Equity", "equity"),
];

fn ledgers(
    pack: &mut Pack,
    tenant: &str,
    cutoff: &str,
    period: &Json,
    prior: Option<&Json>,
) -> Result<()> {
    let entity = if tenant.contains([',', '"']) {
        format!("\"{}\"", tenant.replace('"', "\"\""))
    } else {
        tenant.to_owned()
    };
    let mut trial = String::from(
        "ReportDate,Tenant,Section,AccountID,AccountName,AccountCode,Debit,Credit,YTDDebit,YTDCredit\r\n",
    );
    let mut sub = String::from("Tenant,AccountID,SubledgerBalance\r\n");
    for (code, section, name, key) in ACCOUNTS {
        let signed = |report: &Json| -> Result<BigDecimal> {
            let n = balance(&report["balances"], key)?;
            Ok(if section == "Assets" { n } else { -n })
        };
        let value = signed(period)?;
        let movement = match prior {
            Some(previous) => &value - signed(previous)?,
            None => BigDecimal::zero(),
        };
        let (debit, credit) = split(&movement);
        let (ytd_dr, ytd_cr) = split(&value);
        write!(
            trial,
            "{cutoff},{entity},{section},{code},{name},{code},{debit},{credit},{ytd_dr},{ytd_cr}\r\n"
        ).expect("writing into a String");
        if matches!(key, "AR" | "AP") {
            write!(sub, "{entity},{code},{}\r\n", value.to_plain_string())
                .expect("writing into a String");
        }
    }
    add(pack, &format!("{cutoff}/trial-balance.csv"), &trial)?;
    add(pack, &format!("{cutoff}/subledger.csv"), &sub)
}

struct Forecast {
    record: Value,
    predicted: f64,
}

impl Forecast {
    fn new(period: &Json, cutoff: &str) -> Result<Self> {
        let predicted = balance(period, "predicted_month_end_cash")?
            .to_f64()
            .ok_or("Invalid prediction")?;
        let record = yaml_serde::to_value(json!({
            "label":format!("Quarter forecast at {cutoff}"),"created":cutoff,
            "assumptions":{"dated_cash":period["forecast"],"scope":"Known invoices only; no future sales or purchases"},
            "predicted":{"ending_cash":predicted},"score":null
        }))?;
        Ok(Self { record, predicted })
    }

    fn score(mut self, pack: &mut Pack, period: &Json, cutoff: &str) -> Result<Json> {
        let actual = balance(&period["balances"], "cash")?;
        let observed = actual.to_f64().ok_or("Invalid observation")?;
        let result = score(&[("ending_cash", 1.0)], &|_| Ok((self.predicted, observed)))?;
        self.record["score"] = yaml_serde::to_value(result)?;
        let scored = snapshot_text(&self.record)?;
        add(pack, &format!("{cutoff}/previous-scored.yaml"), &scored)?;
        let predicted = float_text(self.predicted);
        let error = &actual - predicted.parse::<BigDecimal>()?;
        Ok(
            json!({"month_end":cutoff,"predicted":predicted,"actual":actual.to_plain_string(),
                 "error":error.to_plain_string()}),
        )
    }
}

fn review(pack: &mut Pack, input: &str) -> Result<Json> {
    let doc = document(input)?;
    let periods = periods(&doc)?;
    let mut hashes = BTreeMap::new();
    let mut errors = Vec::new();
    let mut previous: Option<Forecast> = None;
    let mut prior = None;
    let entity = text(&doc, "entity")?;
    for period in &periods {
        let cutoff = period["cutoff"].as_str().ok_or("Missing cutoff")?;
        ledgers(pack, entity, cutoff, period, prior)?;
        add_json(pack, &format!("{cutoff}/workpaper.json"), period)?;
        let forecast = Forecast::new(period, cutoff)?;
        let snapshot = snapshot_text(&forecast.record)?;
        add(pack, &format!("{cutoff}/forecast.yaml"), &snapshot)?;
        hashes.insert(cutoff, sha256(snapshot.as_bytes()));
        if let Some(old) = previous {
            errors.push(old.score(pack, period, cutoff)?);
        }
        previous = Some(forecast);
        prior = Some(period);
    }
    Ok(json!({
        "schema_version":"quarter-result.v1","entity":entity,"currency":"AUD","source_sha256":sha256(input.as_bytes()),
        "snapshot_sha256":hashes,"forecast_errors":errors,"periods":periods,
        "scope":"Fabricated closed quarter and known-invoice cash only. No new sales, tax or funding assumptions."
    }))
}

/// Save trial balances, subledgers, workpapers and scored forecasts in a new ZIP.
///
/// # Errors
/// Rejects invalid inputs, unscorable observations and existing output paths.
/// The archive is published only after all records have been generated.
pub fn quarter_archive(input: &str, output: &Path) -> Result<Json> {
    if !output
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        return Err("Expected a new .zip file".into());
    }
    let mut pack = Pack::new(Cursor::new(Vec::new()));
    let report = review(&mut pack, input)?;
    add_json(&mut pack, "quarter.json", &report)?;
    let bytes = pack.finish()?.into_inner();
    save_new(&std::path::absolute(output)?, &bytes)?;
    Ok(report)
}
