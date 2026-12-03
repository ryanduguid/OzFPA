//! Cross-language checks need the Python project or the published wheel.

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

use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Case {
    command: String,
    config: String,
    scenarios: Option<String>,
    expected: Option<Value>,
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

fn compare(dir: &Path, case: Case, index: usize) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"));
    cmd.current_dir(dir).arg(&case.command).arg("cash.yaml");
    fs::write(dir.join("cash.yaml"), &case.config).unwrap();
    if let Some(changes) = &case.scenarios {
        fs::write(dir.join("scenarios.yaml"), changes).unwrap();
        cmd.args(["--scenarios", "scenarios.yaml"]);
    }
    let run = run(&mut cmd, index);
    let error = String::from_utf8_lossy(&run.stderr);
    if let Some(expected) = case.expected {
        assert!(
            run.status.success() && error.is_empty(),
            "case {index}: {error}"
        );
        let actual: Value = serde_json::from_slice(&run.stdout).unwrap();
        // Serialise both maps in key order, preserving integer types and signed zero.
        assert_eq!(
            actual.to_string(),
            expected.to_string(),
            "case {index}: {}",
            case.config
        );
    } else {
        assert_eq!(run.status.code(), Some(2));
        assert!(run.stdout.is_empty() && !error.is_empty());
    }
    for (file, input) in [
        ("cash.yaml", Some(case.config)),
        ("scenarios.yaml", case.scenarios),
    ] {
        if let Some(text) = input {
            let path = dir.join(file);
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
            fs::remove_file(path).unwrap();
        }
    }
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
}

fn python_cases(shared: bool) -> Vec<Case> {
    let venv = env::var_os("VIRTUAL_ENV").expect("activate the Python environment first");
    let python = Path::new(&venv).join(if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    });
    let mut cmd = Command::new(python);
    if shared {
        cmd.arg("-I");
    }
    let inputs = cases::inputs(shared);
    assert_eq!(inputs.len(), if shared { 256 } else { 310 });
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

fn check(shared: bool, label: &str) {
    let mut cases = python_cases(shared);
    if shared {
        // Assert the old wheel spelling separately. Rust follows the current
        // checkout, which trims this label. Compare every other field as usual.
        let padded = cases.last_mut().unwrap();
        assert_eq!(padded.command, "reforecast");
        let name = &mut padded.expected.as_mut().unwrap()["config"]["receipts"][0]["name"];
        assert_eq!(name, " Sale ");
        *name = Value::String("Sale".into());
    }
    for changes in [
        "scenarios: [{name: Stress, extra_payments: {1: 200, !x 1: 1}}]",
        "scenarios: [{name: First}, {name: Second, receipts: [{name: Missing}]}]",
    ] {
        cases.push(Case {
            command: "cash13".into(),
            config: "opening_cash: 100\\nweeks: 1".into(),
            scenarios: Some(changes.into()),
            expected: None,
        });
    }
    let dir = env::temp_dir().join(format!("au-fpa-pack-{label}-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    for (index, case) in cases.into_iter().enumerate() {
        compare(&dir, case, index);
    }
    fs::remove_dir(dir).unwrap();
}

#[test]
#[ignore = "requires the checkout's Python environment"]
fn checkout() {
    check(false, "checkout");
}

#[test]
#[ignore = "requires a separate Python environment with au-fpa-pack 0.9.0"]
fn wheel() {
    check(true, "wheel");
}
