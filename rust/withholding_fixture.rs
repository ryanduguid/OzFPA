//! A disposable local executable for the pay adapter. No Python or calculator installation.
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

pub fn pay() -> Value {
    json!({"role_name": "Example role", "payday": "2026-07-03", "earnings": "370.00",
           "pay_period": "weekly", "scale": 2, "scope_confirmed": true})
}

pub fn reply() -> Value {
    json!({
        "ok": true, "engine": "australian-tax-calculators", "engine_version": "fixture",
        "calculation": "payg_withholding", "period": "2026-27 weekly", "rates": {"scale": "2"},
        "sources": ["sample"], "source_checked": "2026-07-01", "warnings": ["review"],
        "scope": "fabricated", "amounts": {"withholding": "1.00"}
    })
}

pub fn calculator(dir: &Path) -> PathBuf {
    let source = dir.join("fixture.rs");
    let executable = dir.join(format!("fixture{}", env::consts::EXE_SUFFIX));
    fs::write(
        &source,
        r#"
use std::{env, fs, io::{self, Write}, time::Duration};
fn main() {
    assert_eq!(env::args().skip(1).collect::<Vec<_>>(), ["payg-withholding", "--refusal-json"]);
    let root = env::current_exe().unwrap().parent().unwrap().to_owned();
    let request = io::read_to_string(io::stdin()).unwrap();
    fs::write(root.join("request"), &request).unwrap();
    let reply = fs::read(root.join("reply")).unwrap();
    if reply == b"wait" { std::thread::sleep(Duration::from_secs(60)); }
    if request.contains("999.00") || reply == b"fail" {
        eprintln!("usage: calculator\nsecond line");
        std::process::exit(2);
    }
    io::stdout().write_all(&reply).unwrap();
    if root.join("failed").exists() { std::process::exit(2); }
}
"#,
    )
    .unwrap();
    let result = Command::new("rustc")
        .arg("--edition=2024")
        .arg(source)
        .arg("-o")
        .arg(&executable)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    executable
}
