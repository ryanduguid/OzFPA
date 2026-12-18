// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

use super::*;
use std::collections::HashMap;
use std::fs;
use tempfile::TempDir;

struct StubFetcher {
    responses: HashMap<String, Result<String, String>>,
    expected_key: Option<String>,
}

impl HttpFetcher for StubFetcher {
    fn fetch_text(&self, url: &str, api_key: Option<&str>) -> Result<String, String> {
        if url.starts_with(ABS_BASE) {
            assert_eq!(api_key, self.expected_key.as_deref());
        } else {
            assert_eq!(api_key, None);
        }
        self.responses
            .get(url)
            .cloned()
            .unwrap_or_else(|| Err(format!("unexpected URL {url}")))
    }
}

fn rba_f1_csv() -> String {
    [
        "F1 INTEREST RATES AND YIELDS - MONEY MARKET",
        "Title,Cash Rate Target",
        "Units,Per cent",
        "Series ID,FIRMMCRTD",
        "01-Dec-2026,3.85",
    ]
    .join("\n")
}

fn rba_f11_csv() -> String {
    [
        "F11.1 EXCHANGE RATES",
        "Title,AUD/USD,Trade-weighted Index",
        "Units,USD,Index",
        "Series ID,FXRUSD,FXRTWI",
        "01-Dec-2026,0.6520,61.4",
    ]
    .join("\n")
}

fn abs_csv(period: &str, value: &str) -> String {
    format!(
        "TIME_PERIOD,OBS_VALUE,UNIT_MEASURE,REGION\n\
         {period},{value},Index,AUS\n"
    )
}

fn rba_responses() -> HashMap<String, Result<String, String>> {
    HashMap::from([
        (format!("{RBA_BASE}/f1-data.csv"), Ok(rba_f1_csv())),
        (format!("{RBA_BASE}/f11.1-data.csv"), Ok(rba_f11_csv())),
    ])
}

fn sample_date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 18).expect("valid date")
}

#[test]
fn skips_abs_without_key_and_saves_rba() {
    let dir = TempDir::new().expect("temp dir");
    let fetcher = StubFetcher {
        responses: rba_responses(),
        expected_key: None,
    };
    let args = vec![OsString::from("--out"), dir.path().as_os_str().to_owned()];
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run(
        &args,
        &fetcher,
        None,
        sample_date(),
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(stderr.is_empty());
    let parsed: serde_json::Value = serde_json::from_slice(&stdout).expect("json report");
    assert_eq!(parsed["saved"].as_array().expect("saved").len(), 3);
    assert_eq!(parsed["skipped"].as_object().expect("skipped").len(), 7);
    assert!(parsed["errors"].as_object().expect("errors").is_empty());
    assert!(
        dir.path()
            .join("rba_cash_rate_target_2026-12-18.json")
            .is_file()
    );
}

#[test]
fn require_abs_fails_without_key() {
    let dir = TempDir::new().expect("temp dir");
    let fetcher = StubFetcher {
        responses: rba_responses(),
        expected_key: None,
    };
    let args = vec![
        OsString::from("--out"),
        dir.path().as_os_str().to_owned(),
        OsString::from("--require-abs"),
    ];
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run(
        &args,
        &fetcher,
        None,
        sample_date(),
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(code, ExitCode::FAILURE);
    let parsed: serde_json::Value = serde_json::from_slice(&stdout).expect("json report");
    assert_eq!(
        parsed["errors"]["abs"].as_str(),
        Some("ABS_API_KEY required (--require-abs)")
    );
}

fn abs_responses() -> BTreeMap<String, Result<String, String>> {
    BTreeMap::from([
        (
            format!("{ABS_BASE}/data/CPI_H/csv"),
            Ok(abs_csv("2026-10", "141.2")),
        ),
        (
            format!("{ABS_BASE}/data/CPI_Q_H/csv"),
            Ok(abs_csv("2026-Q3", "140.8")),
        ),
        (
            format!("{ABS_BASE}/data/WPI_H/csv"),
            Ok(abs_csv("2026-Q3", "152.1")),
        ),
        (
            format!("{ABS_BASE}/data/RT_H/csv"),
            Ok(abs_csv("2025-06", "37500.0")),
        ),
        (
            format!("{ABS_BASE}/data/LF_H/csv"),
            Ok(abs_csv("2026-10", "4.1")),
        ),
        (
            format!("{ABS_BASE}/data/AWE_H/csv"),
            Ok(abs_csv("2026-S1", "2050.5")),
        ),
        (
            format!("{ABS_BASE}/data/PPI_FD_H/csv"),
            Ok(abs_csv("2026-Q3", "121.4")),
        ),
    ])
}

#[test]
fn fetches_rba_and_abs_with_key_and_dimensions() {
    let dir = TempDir::new().expect("temp dir");
    let mut responses = rba_responses();
    responses.extend(abs_responses());
    let fetcher = StubFetcher {
        responses,
        expected_key: Some("synthetic-test-key".to_owned()),
    };
    let args = vec![
        OsString::from("--out"),
        dir.path().as_os_str().to_owned(),
        OsString::from("--dimension"),
        OsString::from("REGION=AUS"),
    ];
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run(
        &args,
        &fetcher,
        Some("synthetic-test-key"),
        sample_date(),
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(code, ExitCode::SUCCESS);
    let parsed: serde_json::Value = serde_json::from_slice(&stdout).expect("json report");
    assert_eq!(parsed["saved"].as_array().expect("saved").len(), 10);
    assert!(parsed["skipped"].as_object().expect("skipped").is_empty());
    assert!(parsed["errors"].as_object().expect("errors").is_empty());
    let saved_cpi = fs::read_to_string(dir.path().join("abs_cpi_monthly_2026-12-18.json"))
        .expect("cpi snapshot");
    assert!(saved_cpi.contains("\"141.2\"") || saved_cpi.contains("141.2"));
}

#[test]
fn rba_only_omits_abs_and_records_individual_errors() {
    let dir = TempDir::new().expect("temp dir");
    let mut responses = rba_responses();
    responses.insert(
        format!("{RBA_BASE}/f1-data.csv"),
        Err("simulated timeout".to_owned()),
    );
    let fetcher = StubFetcher {
        responses,
        expected_key: None,
    };
    let args = vec![
        OsString::from("--out"),
        dir.path().as_os_str().to_owned(),
        OsString::from("--rba-only"),
    ];
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run(
        &args,
        &fetcher,
        None,
        sample_date(),
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(code, ExitCode::FAILURE);
    let parsed: serde_json::Value = serde_json::from_slice(&stdout).expect("json report");
    assert_eq!(parsed["saved"].as_array().expect("saved").len(), 2);
    assert!(parsed["skipped"].as_object().expect("skipped").is_empty());
    assert_eq!(
        parsed["errors"]["rba:cash_rate_target"].as_str(),
        Some("simulated timeout")
    );
}

#[test]
fn help_and_bad_args_behave_as_expected() {
    let fetcher = StubFetcher {
        responses: HashMap::new(),
        expected_key: None,
    };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let help = run(
        &[OsString::from("--help")],
        &fetcher,
        None,
        sample_date(),
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(help, ExitCode::SUCCESS);
    assert!(String::from_utf8_lossy(&stdout).contains("Usage: driver-fetch"));

    let bad = run(
        &[OsString::from("--unknown")],
        &fetcher,
        None,
        sample_date(),
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(bad, ExitCode::from(2));
    assert!(String::from_utf8_lossy(&stderr).contains("unrecognised argument"));
}

#[test]
fn live_fetcher_refuses_http() {
    let fetcher = LiveFetcher::new();
    let err = fetcher
        .fetch_text(
            "http://www.rba.gov.au/statistics/tables/csv/f1-data.csv",
            None,
        )
        .expect_err("non-HTTPS must fail");
    assert!(err.contains("refusing non-HTTPS"));
}

#[test]
fn parse_args_rejects_duplicate_dimension() {
    let args = vec![
        OsString::from("--dimension"),
        OsString::from("REGION=AUS"),
        OsString::from("--dimension"),
        OsString::from("REGION=NSW"),
    ];
    let err = parse_args(&args).expect_err("duplicate dimension must fail");
    assert!(err.contains("duplicate --dimension column"));
}

#[test]
fn bounded_body_enforces_size_limit_and_utf8() {
    let mut exact = io::Cursor::new(b"hello".as_slice());
    assert_eq!(
        read_bounded_body(&mut exact, "https://example.invalid/a", 5).expect("exact fit"),
        "hello"
    );
    let mut too_big = io::Cursor::new(b"hello!".as_slice());
    let err = read_bounded_body(&mut too_big, "https://example.invalid/a", 5)
        .expect_err("oversized body must fail");
    assert!(err.contains("exceeded 5 bytes"));

    let mut bad_utf8 = io::Cursor::new([0xffu8, 0xfe]);
    let err = read_bounded_body(&mut bad_utf8, "https://example.invalid/a", 8)
        .expect_err("invalid UTF-8 must fail");
    assert!(err.contains("non-UTF-8 body"));
}

#[test]
fn agent_refuses_redirects() {
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind redirect");
    let addr = listener.local_addr().expect("redirect addr");
    let server = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/other\r\nContent-Length: 0\r\n\r\n",
            );
        }
    });
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(true)
        .timeout_global(Some(Duration::from_millis(500)))
        .build()
        .into();
    let response = agent
        .get(format!("http://{addr}/data"))
        .header("x-api-key", "synthetic-key")
        .call()
        .expect("max_redirects(0) returns 302 response without following");
    let err = check_ok_status(response.status().as_u16(), "https://example.invalid/data")
        .expect_err("302 status must be rejected");
    assert!(err.contains("302"), "unexpected error: {err}");
    server.join().expect("redirect thread");
}

#[test]
fn agent_enforces_timeout() {
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind slow");
    let addr = listener.local_addr().expect("slow addr");
    let server = thread::spawn(move || {
        if let Ok((_stream, _)) = listener.accept() {
            thread::sleep(Duration::from_millis(500));
        }
    });
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(true)
        .timeout_global(Some(Duration::from_millis(150)))
        .build()
        .into();
    let err = agent
        .get(format!("http://{addr}/slow"))
        .call()
        .expect_err("stalled server must time out");
    assert!(
        matches!(err, ureq::Error::Timeout(_)),
        "unexpected timeout error: {err}"
    );
    server.join().expect("slow thread");
}
