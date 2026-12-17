// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! Run the fictional Ridgeline weekly cash decisions and liquidity grid.
use au_fpa_pack::{Config, apply_scenario, cash13_decisions, load_cash13_config, opening_buffer};
use serde_json::{Value, json};
use std::{env, error::Error, ffi::OsString, fs, io::Write, path::Path};

mod briefing;
#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const BASE: &str = include_str!("cash13.yaml");
const SCENARIOS: &str = include_str!("scenarios.yaml");
const USAGE: &str =
    "ridgeline decisions --output NEW_DIR | liquidity [--floor AMOUNT] --output NEW_DIR";

fn decisions(config: &Config) -> Result<Value> {
    Ok(json!({
        "horizon_weeks":config.weeks,
        "opening_cash":config.opening_cash,
        "scenarios":cash13_decisions(config,SCENARIOS)?,
        "metrics":briefing::metrics(),
        "boundary":"Weekly raw cash in model currency units. No calendar start, funding approval, automatic draw or intraweek timing is supplied."
    }))
}

fn liquidity(config: &Config, floor: f64) -> Result<Value> {
    let cases: Value = yaml_serde::from_str(SCENARIOS)?;
    let hires = cases["scenarios"]
        .as_array()
        .ok_or("missing scenarios")?
        .iter()
        .find(|s| s["name"] == "Hire two staff from week 5")
        .and_then(|s| s["add_disbursements"].as_array())
        .filter(|flows| !flows.is_empty())
        .ok_or("missing hiring package")?;
    let mut cells = Vec::new();
    for delay in 0..=5 {
        for hiring in [false, true] {
            let scenario = json!({
                "name":"Receipt delay and hiring",
                "receipts":[{"name":"Wholesale AR collection","delay_weeks":delay}],
                "add_disbursements": if hiring { hires.as_slice() } else { &[] }
            });
            let changed = apply_scenario(config, &scenario.to_string())?;
            let mut cell = opening_buffer(&changed, floor)?;
            cell["delay_weeks"] = json!(delay);
            cell["hiring_package"] = json!(hiring);
            cells.push(cell);
        }
    }
    Ok(json!({
        "floor":floor,"horizon_weeks":config.weeks,"opening_cash":config.opening_cash,
        "liquidity_fields":{
            "additional_opening_buffer":"max(0, floor minus minimum weekly ending cash), in model currency units",
            "meets_floor_without_buffer":"all weekly ending cash meets the floor; excludes opening cash and intraweek timing",
            "buffered":"a full rerun with the additional opening buffer; no receipts or payments changed"
        },
        "cells":cells,
        "boundary":concat!("The zero floor is a fabricated demonstration, not an approved liquidity policy. ",
            "An opening buffer is counterfactual cash, not available funding. ",
            "This finite grid does not establish an optimum, intraweek solvency or financing approval.")
    }))
}

fn write_pair(path: &Path, name: &str, pack: &Value, markdown: &str) -> Result<()> {
    let mut json = serde_json::to_vec_pretty(pack)?;
    json.push(b'\n');
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir(path)?;
    for (ext, bytes) in [("json", json.as_slice()), ("md", markdown.as_bytes())] {
        fs::File::create_new(path.join(format!("{name}.{ext}")))?.write_all(bytes)?;
    }
    Ok(())
}

fn options<'a>(
    command: &std::ffi::OsStr,
    options: &'a [OsString],
) -> Result<(&'a Path, Option<f64>)> {
    let mut floor = None;
    let mut output = None;
    for pair in options.chunks(2) {
        match pair {
            [flag, value] if flag == "--output" && output.is_none() && !value.is_empty() => {
                output = Some(Path::new(value));
            }
            [flag, value] if flag == "--floor" && floor.is_none() && command == "liquidity" => {
                floor = Some(value.to_str().ok_or(USAGE)?.parse::<f64>()?);
            }
            _ => return Err(USAGE.into()),
        }
    }
    Ok((output.ok_or(USAGE)?, floor))
}

fn run(args: &[OsString]) -> Result<()> {
    let (command, flags) = args.split_first().ok_or(USAGE)?;
    let (path, floor) = options(command, flags)?;
    let cfg = load_cash13_config(BASE)?;
    match command.to_str() {
        Some("decisions") => {
            let pack = decisions(&cfg)?;
            write_pair(path, "decisions", &pack, &briefing::decisions(&pack))?;
            println!("RIDGELINE DECISIONS WRITTEN");
        }
        Some("liquidity") => {
            let pack = liquidity(&cfg, floor.unwrap_or_default())?;
            write_pair(path, "liquidity", &pack, &briefing::liquidity(&pack))?;
            println!("CASH CONSTRAINTS QUALIFIED");
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn main() -> Result<()> {
    run(&env::args_os().skip(1).collect::<Vec<_>>())
}
