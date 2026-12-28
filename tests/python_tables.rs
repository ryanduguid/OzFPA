//! Cross-language checks need the Python project or the published wheel.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::{
    env, fs,
    io::{Read, Write},
    path::Path,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

#[path = "python_tables/cases.rs"]
mod cases;
#[path = "../rust/withholding_fixture.rs"]
mod withholding_fixture;

use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Case {
    command: String,
    config: String,
    scenarios: Option<String>,
    delay: Option<[String; 3]>,
    expected: Value,
}

fn drain(mut stream: impl Read) -> Vec<u8> {
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    bytes
}

fn run(cmd: &mut Command, index: usize) -> Output {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Drain both pipes whilst waiting so a large result cannot stall the child.
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let stdout = thread::spawn(move || drain(stdout));
    let stderr = thread::spawn(move || drain(stderr));
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Output {
                status,
                stdout: stdout.join().unwrap(),
                stderr: stderr.join().unwrap(),
            };
        }
        if start.elapsed() >= Duration::from_secs(30) {
            let _ = child.kill();
            child.wait().unwrap();
            panic!("case {index} exceeded 30 seconds: {cmd:?}");
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn au_fpa_pack_bin() -> std::ffi::OsString {
    env::var_os("AU_FPA_PACK_BIN")
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| std::ffi::OsString::from(env!("CARGO_BIN_EXE_au-fpa-pack")))
}

fn invoke(
    dir: &Path,
    command: &str,
    config: &str,
    scenarios: Option<&str>,
    delay: Option<&[String; 3]>,
    index: usize,
) -> Output {
    let mut cmd = Command::new(au_fpa_pack_bin());
    cmd.current_dir(dir).arg(command).arg("cash.yaml");
    if let Some(args) = delay {
        cmd.arg("--delay").args(args);
    }
    fs::write(dir.join("cash.yaml"), config).unwrap();
    if let Some(changes) = scenarios {
        fs::write(dir.join("scenarios.yaml"), changes).unwrap();
        cmd.args(["--scenarios", "scenarios.yaml"]);
    }
    let output = run(&mut cmd, index);
    for (file, input) in [("cash.yaml", Some(config)), ("scenarios.yaml", scenarios)] {
        if let Some(text) = input {
            let path = dir.join(file);
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
            fs::remove_file(path).unwrap();
        }
    }
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    output
}

#[test]
fn rejects_invalid_scenarios_without_partial_output() {
    let dir = env::temp_dir().join(format!("au-fpa-pack-invalid-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let config = "opening_cash: 100\nweeks: 1";
    assert!(
        invoke(&dir, "cash13", config, None, None, 0)
            .status
            .success()
    );
    for (changes, message) in [
        (
            "scenarios: [{name: Stress, extra_payments: {1: 200, !x 1: 1}}]",
            "scenarios: unsupported YAML tag",
        ),
        (
            "scenarios: [{name: First}, {name: Second, receipts: [{name: Missing}]}]",
            "Second: no matching base flow named Missing",
        ),
    ] {
        let output = invoke(&dir, "cash13", config, Some(changes), None, 1);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), message);
    }
    fs::remove_dir(dir).unwrap();
}

#[test]
fn rejects_inconsistent_integer_closes_without_partial_output() {
    let dir = env::temp_dir().join(format!("au-fpa-pack-balance-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let base = "forecast: {window_start: 2026-01-01, weeks: 2, opening_cash: 2}
actuals_by_week:
  2026-01-01: {receipts: 0, disbursements: 0, ending_cash: 2}
  2026-01-08: {receipts: 9007199254740991, disbursements: 9007199254740991, ending_cash: 1}
";
    for (command, extra) in [
        ("weekly-actuals-score", "score_lines: [ending_cash]"),
        (
            "reforecast",
            "predicted: []\ninvoices: []\nreceipts: []\nopen_invoices: []",
        ),
    ] {
        let output = invoke(&dir, command, &format!("{base}{extra}"), None, None, 0);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("actual balance does not reconcile for 2026-01-08")
        );
    }
    fs::remove_dir(dir).unwrap();
}

fn python() -> Command {
    let venv = env::var_os("VIRTUAL_ENV").expect("activate the Python environment first");
    Command::new(Path::new(&venv).join(if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    }))
}

fn python_cases(wheel: bool) -> Vec<Case> {
    let mut cmd = python();
    if wheel {
        cmd.arg("-I");
    }
    let mut inputs = cases::inputs();
    assert_eq!(inputs.len(), 671);
    // The released wheel predates the cent comparison, opening_drawn and facility_rate.
    inputs.retain(|row| {
        !wheel
            || (!row.to_string().contains("One cent short")
                && !row.to_string().contains("opening_drawn")
                && !row.to_string().contains("facility_rate"))
    });
    let mut child = cmd
        .arg("scripts/check_cash13.py")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&inputs).unwrap())
        .unwrap();
    let reference = child.wait_with_output().unwrap();
    assert!(
        reference.status.success(),
        "{}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let cases: Vec<Case> = serde_json::from_slice(&reference.stdout).unwrap();
    assert_eq!(cases.len(), inputs.len());
    cases
}

fn adjust_legacy_amounts(cases: &mut [Case]) {
    // Assert each legacy amount before comparing the corrected result. The
    // remaining fields still match the wheel without adjustment.
    let mut corrected = 0;
    for case in cases {
        match case.command.as_str() {
            "payg-instalment-schedule" => {
                let config: Value = yaml_serde::from_str(&case.config).unwrap();
                let (index, legacy, revised) = match config["rate"].as_f64() {
                    Some(0.085) => (1, 969.1785, 969.1785000000001),
                    Some(0.5) => (0, 5000000000000000.0, 5000000000000001.0),
                    _ => continue,
                };
                let amount = &mut case.expected[index]["amount"];
                assert_eq!(amount.as_f64(), Some(legacy));
                *amount = Value::from(revised);
                corrected += 1;
            }
            "payments-by-month" => {
                let config: Value = yaml_serde::from_str(&case.config).unwrap();
                let (legacy, revised) = match config["schedule"][0]["amount"].as_f64() {
                    Some(1e16) => (10.0, 9.99),
                    Some(f64::MAX) => (0.0, 2.0_f64.powi(970)),
                    _ => continue,
                };
                let amount = &mut case.expected["2027-03"];
                assert_eq!(amount.as_f64(), Some(legacy));
                *amount = Value::from(revised);
                corrected += 1;
            }
            _ => {}
        }
    }
    assert_eq!(corrected, 7);
}

fn check(wheel: bool, label: &str) {
    let mut cases = python_cases(wheel);
    if wheel {
        adjust_legacy_amounts(&mut cases);
    }
    let workers = thread::available_parallelism()
        .map_or(2, |n| n.get().min(4))
        .min(cases.len().max(1));
    let next = AtomicUsize::new(0);
    let cases = cases.as_slice();
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let dir = tempfile::Builder::new()
                    .prefix(&format!("au-fpa-pack-{label}-"))
                    .tempdir()
                    .expect("temp dir for parallel python_tables worker");
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(case) = cases.get(index) else {
                        break;
                    };
                    let output = invoke(
                        dir.path(),
                        &case.command,
                        &case.config,
                        case.scenarios.as_deref(),
                        case.delay.as_ref(),
                        index,
                    );
                    let error = String::from_utf8_lossy(&output.stderr);
                    assert!(
                        output.status.success() && error.is_empty(),
                        "case {index}: {error}"
                    );
                    let actual: Value = serde_json::from_slice(&output.stdout)
                        .expect("au-fpa-pack stdout must be valid JSON");
                    // Serialise both maps in key order, preserving integer types and signed zero.
                    assert_eq!(
                        actual.to_string(),
                        case.expected.to_string(),
                        "case {index}: {}",
                        case.config
                    );
                }
            });
        }
    });
}

#[test]
#[ignore = "requires the checkout's Python environment"]
fn checkout() {
    check(false, "checkout");
}

#[test]
#[ignore = "requires the checkout's Python environment"]
fn checkout_role_withholding() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let exe = withholding_fixture::calculator(dir);
    let input = dir.join("cases.json");
    let cases = withholding_cases();
    fs::write(&input, serde_json::to_vec(&cases).unwrap()).unwrap();
    let reference = run(
        python()
            .arg("-c")
            .arg(PYTHON_WITHHOLDING)
            .arg(&exe)
            .arg(input),
        0,
    );
    assert!(
        reference.status.success(),
        "{}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let expected: Vec<(Value, Value)> = serde_json::from_slice(&reference.stdout).unwrap();
    assert_eq!(expected.len(), cases.len());
    assert_eq!(expected.iter().filter(|(_, r)| !r.is_null()).count(), 30);
    let request = dir.join("request");
    for ((pay, reply), (sent, result)) in cases.into_iter().zip(expected) {
        fs::remove_file(&request).unwrap();
        fs::write(dir.join("reply"), reply).unwrap();
        let native = au_fpa_pack::calculate_role_withholding(
            &serde_json::json!([pay]).to_string(),
            &exe,
            "fixture",
            Duration::from_secs(10),
        );
        let actual: Value = serde_json::from_slice(&fs::read(&request).unwrap()).unwrap();
        assert_eq!(actual, sent);
        if result.is_null() {
            native.unwrap_err();
        } else {
            assert_eq!(serde_json::to_value(native.unwrap()).unwrap(), result);
        }
    }
}

fn withholding_cases() -> Vec<(Value, String)> {
    use withholding_fixture::{pay, reply};
    let mut cases = Vec::new();
    for (day, year) in [("2026-06-30", "2025-26"), ("2026-07-01", "2026-27")] {
        for period in ["weekly", "fortnightly", "monthly"] {
            for scale in [1, 2, 3, 5, 6] {
                let mut row = pay();
                row["payday"] = day.into();
                row["pay_period"] = period.into();
                row["scale"] = scale.into();
                let mut evidence = reply();
                evidence["period"] = format!("{year} {period}").into();
                evidence["rates"]["scale"] = scale.to_string().into();
                cases.push((row, evidence.to_string()));
            }
        }
    }
    for key in [
        "engine_version",
        "period",
        "sources",
        "scope",
        "amounts",
        "warnings",
    ] {
        let mut invalid = reply();
        invalid[key] = Value::Null;
        cases.push((pay(), invalid.to_string()));
    }
    cases.push((pay(), r#"{"ok":false,"code":"period.unsupported"}"#.into()));
    cases
}

// Only the reference call needs Python. Both adapters run the same local fixture.
const PYTHON_WITHHOLDING: &str = r#"
import json, sys
from datetime import date
from decimal import Decimal
from pathlib import Path
from pyfpa.au.payg_withholding import RolePay
from pyfpa.io.native_tax import calculate_role_withholding
exe = Path(sys.argv[1])
results = []
for row, reply in json.loads(Path(sys.argv[2]).read_bytes()):
    exe.with_name("request").unlink(missing_ok=True)
    exe.with_name("reply").write_bytes(reply.encode())
    pay = RolePay(**{**row, "payday": date.fromisoformat(row["payday"]), "earnings": Decimal(row["earnings"])})
    try:
        result, = calculate_role_withholding([pay], executable=exe, engine_version="fixture")
        item = dict(role_name=pay.role_name, payday=str(pay.payday), earnings=str(pay.earnings),
                    withholding=str(result.withholding))
        report = dict(role_withholding=[item], evidence_json=[result.evidence_json])
    except ValueError:
        report = None
    results.append([json.loads(exe.with_name("request").read_bytes()), report])
print(json.dumps(results))
"#;

#[test]
#[ignore = "requires the checkout's Python environment"]
fn checkout_experiment() {
    use au_fpa_pack::{CompanyWorkspace, saved_record};
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    CompanyWorkspace::initialize(root, "Example").unwrap();
    let workspace = CompanyWorkspace::open(root).unwrap().unwrap();
    let records = json!([
        {"slug":"draft","created":"2026-12-17","hypothesis":"yes"},
        {"slug":"receipts","schema_version":2,"created":"2026-12-17","hypothesis":"1:20",
         "status":"accepted","snapshot":"2026-12-17","evidence":["Café\nReceipts"],
         "training_periods":["2025-07"],"holdout_periods":["2026-12"],
         "metrics_after":{"yes":1.25e-12},"files_changed":["receipts.yaml"],
         "checks":[{"name":"cash","result":"pass"}],
         "decision":{"outcome":"accepted","decided_by":"Example","decided_at":"2026-12-17"}}
    ]);
    for row in records.as_array().unwrap() {
        let experiment = saved_record(&row.to_string()).unwrap();
        workspace.record_experiment(&experiment, false).unwrap();
    }
    let inputs = root.join("records.json");
    fs::write(&inputs, records.to_string()).unwrap();
    let reference = run(python().arg("-c").arg(PYTHON_EXPERIMENT).arg(inputs), 0);
    assert!(
        reference.status.success(),
        "{}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let expected: Value = serde_json::from_slice(&reference.stdout).unwrap();
    let loaded = workspace.experiments().unwrap();
    assert_eq!(serde_json::to_value(loaded).unwrap(), expected);
}

const PYTHON_EXPERIMENT: &str = r#"
import json, sys
from pathlib import Path
from pyfpa.memory.experiments import Experiment, load_experiment, save_experiment
source = Path(sys.argv[1])
folder = source.parent / ".fpa" / "experiments"
rows = []
for item in json.loads(source.read_text(encoding="utf-8")):
    record = Experiment.model_validate(item)
    assert load_experiment(folder / (record.slug + ".experiment.yaml")) == record
    save_experiment(record, folder, overwrite=True)
    rows.append(record.model_dump())
print(json.dumps(rows))
"#;

#[test]
#[ignore = "requires a separate Python environment with au-fpa-pack 0.12.1"]
fn wheel() {
    check(true, "wheel");
}
