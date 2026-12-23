// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! Fetch and snapshot RBA and ABS Australian economic driver series with provenance.
//!
//! Uses `au_fpa_pack` for CSV parsing and snapshot persistence whilst keeping
//! HTTP transport isolated to this standalone binary crate.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::io;
use std::io::Read;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use au_fpa_pack::ABS_BASE;
use au_fpa_pack::ABS_DATAFLOWS;
use au_fpa_pack::RBA_BASE;
use au_fpa_pack::RBA_SERIES;
use au_fpa_pack::abs_series;
use au_fpa_pack::rba_series;
use indexmap::IndexMap;
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use serde::Serialize;

const USER_AGENT: &str = "au-fpa-pack (github.com/ryanduguid/OzFPA)";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;
const USAGE: &str = "Usage: driver-fetch [--out DIR] [--rba-only] [--require-abs] \
                     [--dimension COLUMN=VALUE]...\n\n\
                     Snapshot Australian economic driver series (RBA and ABS) to disk.\n\
                     Reads ABS_API_KEY from the host environment; never accepts a key flag.";

#[derive(Debug, PartialEq, Eq)]
struct CliOptions {
    out: PathBuf,
    rba_only: bool,
    require_abs: bool,
    dimensions: IndexMap<String, String>,
    show_help: bool,
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
struct SnapshotReport {
    errors: BTreeMap<String, String>,
    saved: Vec<String>,
    skipped: BTreeMap<String, String>,
}

trait HttpFetcher {
    fn fetch_text(&self, url: &str, api_key: Option<&str>) -> Result<String, String>;
}

struct LiveFetcher {
    agent: ureq::Agent,
}

impl LiveFetcher {
    fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .http_status_as_error(true)
            .build();
        Self {
            agent: config.into(),
        }
    }
}

fn read_bounded_body(reader: &mut dyn Read, url: &str, max_bytes: u64) -> Result<String, String> {
    let mut bytes = Vec::new();
    reader
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("reading body from {url}: {error}"))?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("response from {url} exceeded {max_bytes} bytes"));
    }
    String::from_utf8(bytes).map_err(|error| format!("non-UTF-8 body from {url}: {error}"))
}

fn check_ok_status(status: u16, url: &str) -> Result<(), String> {
    if status != 200 {
        return Err(format!(
            "unexpected HTTP status {status} from {url} (redirects are refused)"
        ));
    }
    Ok(())
}

impl HttpFetcher for LiveFetcher {
    fn fetch_text(&self, url: &str, api_key: Option<&str>) -> Result<String, String> {
        if !url.starts_with("https://") {
            return Err(format!("refusing non-HTTPS driver URL: {url}"));
        }
        let mut request = self.agent.get(url).header("User-Agent", USER_AGENT);
        if let Some(key) = api_key {
            request = request.header("x-api-key", key);
        }
        let mut response = request
            .call()
            .map_err(|error| format!("HTTP request failed for {url}: {error}"))?;
        check_ok_status(response.status().as_u16(), url)?;
        let mut reader = response.body_mut().as_reader();
        read_bounded_body(&mut reader, url, MAX_RESPONSE_BYTES)
    }
}

fn parse_dimension(
    args: &[OsString],
    index: usize,
    dimensions: &mut IndexMap<String, String>,
) -> Result<(), String> {
    let raw = args
        .get(index)
        .and_then(|value| value.to_str())
        .ok_or_else(|| "missing COLUMN=VALUE after --dimension".to_owned())?;
    let (column, value) = raw
        .split_once('=')
        .filter(|(column, _)| !column.is_empty())
        .ok_or_else(|| format!("expected COLUMN=VALUE for --dimension, got {raw:?}"))?;
    if dimensions.contains_key(column) {
        return Err(format!("duplicate --dimension column {column:?}"));
    }
    dimensions.insert(column.to_owned(), value.to_owned());
    Ok(())
}

fn parse_args(args: &[OsString]) -> Result<CliOptions, String> {
    let mut options = CliOptions {
        out: PathBuf::from("data/drivers"),
        rba_only: false,
        require_abs: false,
        dimensions: IndexMap::new(),
        show_help: false,
    };
    let mut index = 0;
    while index < args.len() {
        let arg = args[index]
            .to_str()
            .ok_or_else(|| "CLI argument must be valid UTF-8".to_owned())?;
        match arg {
            "-h" | "--help" => {
                options.show_help = true;
                return Ok(options);
            }
            "--rba-only" => options.rba_only = true,
            "--require-abs" => options.require_abs = true,
            "--out" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "missing directory after --out".to_owned())?;
                options.out = PathBuf::from(value);
            }
            "--dimension" => {
                index += 1;
                parse_dimension(args, index, &mut options.dimensions)?;
            }
            other => return Err(format!("unrecognised argument {other:?}\n{USAGE}")),
        }
        index += 1;
    }
    Ok(options)
}

fn fetch_all(
    options: &CliOptions,
    fetcher: &dyn HttpFetcher,
    abs_api_key: Option<&str>,
    retrieved: Date,
) -> SnapshotReport {
    let mut report = SnapshotReport::default();
    for &(name, (table_csv, _series_id)) in RBA_SERIES {
        let url = format!("{RBA_BASE}/{table_csv}");
        match fetcher
            .fetch_text(&url, None)
            .and_then(|csv| rba_series(name, &csv, retrieved))
            .and_then(|series| series.save_snapshot(&options.out))
        {
            Ok(path) => report.saved.push(path.to_string_lossy().into_owned()),
            Err(error) => {
                report.errors.insert(format!("rba:{name}"), error);
            }
        }
    }
    if !options.rba_only {
        fetch_abs_all(options, fetcher, abs_api_key, retrieved, &mut report);
    }
    report
}

fn fetch_abs_all(
    options: &CliOptions,
    fetcher: &dyn HttpFetcher,
    abs_api_key: Option<&str>,
    retrieved: Date,
    report: &mut SnapshotReport,
) {
    let Some(key) = abs_api_key.filter(|value| !value.is_empty()) else {
        for &(name, _dataflow) in ABS_DATAFLOWS {
            report
                .skipped
                .insert(format!("abs:{name}"), "ABS_API_KEY not set".to_owned());
        }
        if options.require_abs {
            report.errors.insert(
                "abs".to_owned(),
                "ABS_API_KEY required (--require-abs)".to_owned(),
            );
        }
        return;
    };
    for &(name, dataflow) in ABS_DATAFLOWS {
        let url = format!("{ABS_BASE}/data/{dataflow}/csv");
        match fetcher
            .fetch_text(&url, Some(key))
            .and_then(|csv| abs_series(name, &csv, retrieved, &options.dimensions))
            .and_then(|series| series.save_snapshot(&options.out))
        {
            Ok(path) => report.saved.push(path.to_string_lossy().into_owned()),
            Err(error) => {
                report.errors.insert(format!("abs:{name}"), error);
            }
        }
    }
}

fn run(
    args: &[OsString],
    fetcher: &dyn HttpFetcher,
    abs_api_key: Option<&str>,
    retrieved: Date,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let options = match parse_args(args) {
        Ok(options) => options,
        Err(error) => {
            let _ = writeln!(stderr, "{error}");
            return ExitCode::from(2);
        }
    };
    if options.show_help {
        let _ = writeln!(stdout, "{USAGE}");
        return ExitCode::SUCCESS;
    }
    let report = fetch_all(&options, fetcher, abs_api_key, retrieved);
    let rendered = match serde_json::to_string_pretty(&report) {
        Ok(text) => text,
        Err(error) => {
            let _ = writeln!(stderr, "serialising report: {error}");
            return ExitCode::FAILURE;
        }
    };
    if writeln!(stdout, "{rendered}").is_err() {
        return ExitCode::FAILURE;
    }
    if report.errors.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let fetcher = LiveFetcher::new();
    let api_key = env::var("ABS_API_KEY").ok();
    let retrieved = Timestamp::now().to_zoned_datetime(TimeZone::UTC).date();
    run(
        &args,
        &fetcher,
        api_key.as_deref(),
        retrieved,
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    )
}

#[cfg(test)]
mod tests;
