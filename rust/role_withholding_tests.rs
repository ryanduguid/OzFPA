use au_fpa_pack::{calculate_role_withholding, settlement_events_from_config};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::Output,
    time::{Duration, Instant},
};

use super::{
    run,
    withholding_fixture::{calculator, pay, reply},
};

const WAIT: Duration = Duration::from_secs(10);

#[test]
fn withholding_requires_explicit_scope_and_validates_the_batch_first() {
    let exe = std::env::current_exe().unwrap();
    let check = |input: &str| calculate_role_withholding(input, &exe, "fixture", WAIT);
    assert!(check("[]").unwrap().role_withholding.is_empty());
    for (key, value, message) in [
        ("scope_confirmed", json!(false), "explicitly confirmed"),
        ("pay_period", json!("quarterly"), "pay_period"),
        ("role_name", json!(" "), "blank"),
        ("scale", json!(4), "scale must"),
        ("earnings", json!("-3.00"), "finite decimals"),
        ("earnings", json!("10.000"), "2 decimal places"),
        ("payday", json!("2026-02-29"), "YYYY-MM-DD"),
        ("calculator", json!("untrusted.exe"), "unknown field"),
    ] {
        let mut invalid = pay();
        invalid[key] = value;
        let error = check(&json!([pay(), invalid]).to_string()).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
    for invalid in ["null", "{}", "[[]]", r#"[{"scale":1,"scale":2}]"#] {
        assert!(check(invalid).is_err());
    }
    assert!(calculate_role_withholding("[]", Path::new("x.exe"), "a", WAIT).is_err());
    assert!(
        calculate_role_withholding(
            "[]",
            &exe.with_file_name("missing-calculator.exe"),
            "a",
            WAIT
        )
        .is_err()
    );
    assert!(calculate_role_withholding("[]", &exe, " ", WAIT).is_err());
    assert!(calculate_role_withholding("[]", &exe, "a", Duration::ZERO).is_err());
    #[cfg(windows)]
    assert!(calculate_role_withholding("[]", &exe.with_extension("cmd"), "a", WAIT).is_err());
}

#[cfg(windows)]
#[test]
fn withholding_refuses_network_paths_before_accessing_a_share() {
    for path in [r"\\server\share\app.exe", r"\\?\UNC\server\share\app.exe"] {
        let error = calculate_role_withholding("[]", Path::new(path), "fixture", WAIT).unwrap_err();
        assert!(error.contains("local Windows drive"), "{error}");
    }
}

fn refuses_bad_evidence(exe: &Path, file: &Path) {
    let input = json!([pay()]).to_string();
    let refuse = |bytes: &[u8]| {
        fs::write(file, bytes).unwrap();
        calculate_role_withholding(&input, exe, "fixture", WAIT).unwrap_err()
    };
    for (key, value) in [
        ("engine", json!("other")),
        ("engine_version", json!("different")),
        ("calculation", json!("other")),
        ("period", json!("2025-26 weekly")),
        ("rates", json!({"scale": 2})),
        ("rates", Value::Null),
        ("warnings", json!([])),
        ("warnings", json!(["ok", " "])),
        ("sources", json!([1])),
        ("sources", Value::Null),
        ("source_checked", json!("")),
        ("scope", json!(false)),
        ("amounts", json!({"withholding":1})),
        ("ok", json!(1)),
    ] {
        let mut body = reply();
        body[key] = value;
        refuse(body.to_string().as_bytes());
    }
    for value in ["1.50", "371", "-1", "NaN", "1.000", "bad"] {
        let mut body = reply();
        body["amounts"]["withholding"] = json!(value);
        refuse(body.to_string().as_bytes());
    }
    for invalid in ["[]", "invalid", r#"{"ok":true,"ok":false}"#] {
        refuse(invalid.as_bytes());
    }
    let duplicate = reply()
        .to_string()
        .replacen('{', r#"{"extra":[{"x":0,"\u0078":1}],"#, 1);
    assert!(refuse(duplicate.as_bytes()).contains("invalid JSON"));
    assert!(refuse(&[0xff]).contains("could not complete"));
    assert!(refuse(&vec![b' '; 1024 * 1024 + 1]).contains("could not complete"));
    assert!(refuse(b"fail").ends_with("exited 2: usage: calculator"));
}

fn settle(rows: &Value) {
    let config = json!({
        "payroll": [{"source_period":"2026-07", "gross_wages":370, "bonuses":0,
                    "super_guarantee":0, "payroll_tax":0, "workers_comp":0, "leave_provisions":0}],
        "paydays": ["2026-07-03"], "role_withholding": rows,
        "due_dates": [{"component":"payg_withholding","obligation_date":"2026-07-03","due_date":"2026-08-21"}]
    });
    let events = settlement_events_from_config(&config.to_string()).unwrap();
    assert_eq!(events[0].amount, 369.0);
    assert_eq!(events[1].amount, 1.0);
}

fn refused(output: Output, reason: &str) {
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains(reason), "{error}");
}

fn check_command(exe: &Path, dir: &Path) {
    let file = dir.join("input.json");
    fs::write(&file, json!([pay()]).to_string()).unwrap();
    let evidence = format!("{}\r\n", reply());
    fs::write(dir.join("reply"), &evidence).unwrap();
    let args = [
        "role-withholding",
        file.to_str().unwrap(),
        "--calculator",
        exe.to_str().unwrap(),
        "--engine-version",
        "fixture",
    ];
    check_report(run(&args), &evidence);
    let request: Value = serde_json::from_slice(&fs::read(dir.join("request")).unwrap()).unwrap();
    assert_eq!(
        request,
        json!({"earnings":"370.00","pay_period":"weekly","year":"2026-27",
                                "scale":2,"scope_confirmed":true})
    );
    let mut late = pay();
    late["earnings"] = json!("999.00");
    fs::write(&file, json!([pay(), late]).to_string()).unwrap();
    refused(run(&args), "exited 2: usage: calculator");
    let mut invalid = args;
    invalid[2] = "--unexpected";
    for bad in [
        &args[..2],
        &invalid,
        &[&args[..], &["--unexpected"]].concat(),
    ] {
        refused(run(bad), "Usage:");
    }
    fs::write(dir.join("reply"), "wait").unwrap();
    let start = Instant::now();
    refused(
        run(&[&args[..], &["--timeout", "0.05"]].concat()),
        "could not complete",
    );
    assert!(start.elapsed() < WAIT);
}

fn check_report(result: Output, evidence: &str) {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stderr.is_empty());
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        report["evidence_json"],
        json!([evidence.replace("\r\n", "\n")])
    );
    settle(&report["role_withholding"]);
}

#[test]
fn withholding_calculator_checks_the_request_response_and_process_result() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let exe = calculator(dir);
    check_command(&exe, dir);
    let file = dir.join("reply");
    refuses_bad_evidence(&exe, &file);
    fs::write(dir.join("failed"), "").unwrap();
    let check = |body: Value| {
        fs::write(&file, body.to_string()).unwrap();
        calculate_role_withholding(&json!([pay()]).to_string(), &exe, "fixture", WAIT).unwrap_err()
    };
    assert!(check(reply()).contains("process.failed"));
    let reason = check(json!({"ok":false,"code":"period.unsupported","message":"outside range"}));
    assert!(reason.ends_with("Example role on 2026-07-03: period.unsupported: outside range"));
}

#[test]
fn withholding_refuses_an_existing_file_that_cannot_run() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("empty.exe");
    fs::write(&file, []).unwrap();
    let error = calculate_role_withholding(&json!([pay()]).to_string(), &file, "fixture", WAIT)
        .unwrap_err();
    assert!(error.contains("could not complete"), "{error}");
}

#[test]
fn withholding_preserves_decimal_spelling_and_the_financial_year_boundary() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let exe = calculator(dir);
    let mut before = pay();
    before["payday"] = json!("2026-06-30");
    let mut response = reply();
    response["period"] = json!("2025-26 weekly");
    response["amounts"]["withholding"] = json!("0.00");
    fs::write(dir.join("reply"), response.to_string()).unwrap();
    let mut pays = Vec::new();
    for value in ["-0.00", "12e1", "1e1", "0.01", "１_２.00", "0.12e+2"] {
        before["earnings"] = json!(value);
        pays.push(before.clone());
    }
    let report =
        calculate_role_withholding(&json!(pays).to_string(), &exe, "fixture", WAIT).unwrap();
    let amounts: Vec<_> = report
        .role_withholding
        .iter()
        .map(|row| row.earnings.as_str())
        .collect();
    assert_eq!(amounts, ["-0.00", "1.2E+2", "1E+1", "0.01", "12.00", "12"]);
    assert_eq!(report.evidence_json, vec![response.to_string(); 6]);
}
