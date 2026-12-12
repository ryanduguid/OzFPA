use super::run;
use serde_json::{Value, json};
use std::path::Path;

fn registration(root: &str) -> [&str; 20] {
    [
        "entrypoint-register",
        root,
        "--name",
        "weather",
        "--kind",
        "forecast",
        "--description",
        "Weather accounts",
        "--command-json",
        r#"["python", " forecast.py "]"#,
        "--working-directory",
        "models/./generated",
        "--input",
        "./weekly.yaml",
        "--input",
        "weekly.yaml",
        "--output",
        "./weekly.xlsx",
        "--output",
        "weekly.csv",
    ]
}

#[test]
fn entrypoint_cli_keeps_command_arguments_and_file_lists_separate() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let registry = folder.path().join(".fpa/models/entrypoints.yaml");
    std::fs::write(&registry, "schema_version: '1.0'\nentrypoints:\n- {name: saved, kind: report, description: Saved report, command: [python], working_directory: null}\n").unwrap();
    let legacy = run(&["entrypoint-list", root, "--kind", "report"]);
    assert!(legacy.status.success(), "{:?}", legacy);
    let data = serde_json::from_slice::<Value>(&legacy.stdout).unwrap();
    assert_eq!(data["data"]["entrypoints"][0]["working_directory"], ".");
    assert!(run(&["status", root]).status.success());
    let request = registration(root);
    let registered = run(&request);
    assert!(registered.status.success(), "{:?}", registered);
    let saved = &serde_json::from_slice::<Value>(&registered.stdout).unwrap()["data"]["entrypoint"];
    assert_eq!(saved["working_directory"], "models/generated");
    assert_eq!(saved["command"], json!(["python", "forecast.py"]));
    assert_eq!(saved["inputs"], json!(["weekly.yaml"]));
    assert_eq!(saved["outputs"], json!(["weekly.xlsx", "weekly.csv"]));
    let bytes = std::fs::read(&registry).unwrap();
    assert_eq!(run(&request).status.code(), Some(1));
    assert_eq!(std::fs::read(&registry).unwrap(), bytes);
    let output = run(&["entrypoint-list", root, "--kind", "forecast"]);
    assert!(output.status.success(), "{:?}", output);
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"]["entrypoints"][0],
        *saved
    );
    let mut replacement = request.to_vec();
    replacement.extend(["--kind", "report", "--overwrite"]);
    let updated = run(&replacement);
    assert!(updated.status.success(), "{:?}", updated);
    let data = serde_json::from_slice::<Value>(&updated.stdout).unwrap();
    assert_eq!(data["data"]["entrypoint_count"], 2);
    assert_eq!(data["data"]["entrypoint"]["kind"], "report");
    let output = run(&["entrypoint-list", root, "--kind", "forecast"]);
    let data = serde_json::from_slice::<Value>(&output.stdout).unwrap();
    assert_eq!(data["data"]["entrypoint_count"], 0);
}

#[test]
fn entrypoint_cli_refuses_invalid_metadata_before_writing() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let file = folder.path().join(".fpa/models/entrypoints.yaml");
    let before = std::fs::read(&file).unwrap();
    for (flag, value, message) in [
        (
            "--command-json",
            "[1]",
            "must be a non-empty JSON array of strings",
        ),
        (
            "--command-json",
            r#"["python", "  "]"#,
            "command arguments must not be empty",
        ),
        ("--description", "  ", "description must not be empty"),
        ("--input", "  ", "path must be a non-empty relative path"),
        ("--name", "Invalid name", "name must match"),
    ] {
        let result = run(&[
            "entrypoint-register",
            root,
            "--name",
            "weekly",
            "--kind",
            "forecast",
            "--description",
            "Build a weekly report",
            "--command-json",
            r#"["python", "report.py"]"#,
            flag,
            value,
        ]);
        assert_eq!(result.status.code(), Some(1));
        let error = &serde_json::from_slice::<Value>(&result.stdout).unwrap()["error"];
        assert_eq!(error["type"], "invalid_entrypoint");
        assert!(error["message"].as_str().unwrap().contains(message));
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }
}

fn reject_bad_confidence(root: &str) {
    let rejected = run(&[
        "intake-record",
        root,
        "--key",
        "business_model",
        "--answer",
        "Sample",
        "--source-type",
        "inference",
        "--confidence",
        "bad",
        "--confidence",
        "0.8",
    ]);
    assert_eq!(rejected.status.code(), Some(2));
    let failure: Value = serde_json::from_slice(&rejected.stderr).unwrap();
    assert_eq!(
        failure["error"]["message"],
        "argument --confidence: invalid float value: 'bad'"
    );
}

fn intake(root: &str, command: &str, flags: &[&str]) -> Value {
    let mut args = vec![command, root];
    args.extend_from_slice(flags);
    let output = run(&args);
    assert!(output.status.success(), "{:?}", output);
    serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"].clone()
}

fn record(root: &str, answer: &str, confidence: &str, source_type: &str, source: &str) -> Value {
    intake(
        root,
        "intake-record",
        &[
            "--key",
            "business_model",
            "--answer",
            answer,
            "--source-type",
            source_type,
            "--confidence",
            confidence,
            "--source",
            source,
        ],
    )
}

#[test]
fn intake_cli_keeps_notes_and_records_casefolded_evidence() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    intake(root, "init", &["--business-name", "Weather Accounting"]);
    let file = folder.path().join(".fpa/intake.md");
    let before = b"---\rschema_version: '1.0'\rbusiness_name: Weather Accounting\r---\r# Notes\r\rKeep --- here.\r";
    std::fs::write(&file, before).unwrap();
    assert_eq!(
        intake(root, "intake-next", &["--limit", "１"])["question_count"],
        1
    );
    reject_bad_confidence(root);
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert_eq!(
        record(root, "Straße tariffs", "1e-9", "external", "yes")["fact"]["confidence"],
        1e-9
    );
    let pending = intake(root, "intake-next", &["--limit", "1"]);
    assert_eq!(pending["questions"][0]["reason"], "confirm");
    let receipt = record(
        root,
        "STRASSE TARIFFS",
        "０.７_０",
        "external",
        "quote: [B]",
    );
    assert_eq!(receipt["fact"]["answer"], "Straße tariffs");
    assert_eq!(receipt["fact"]["sources"], json!(["yes", "quote: [B]"]));
    assert_eq!(receipt["next_question_count"], 2);
    let conflict = record(root, "Forecasts", "0.6", "inference", "second survey");
    assert_eq!(conflict["fact"]["answer"], "Straße tariffs");
    assert_eq!(conflict["fact"]["alternatives"], json!(["Forecasts"]));
    let pending = intake(root, "intake-next", &["--limit", "1"]);
    assert_eq!(pending["questions"][0]["reason"], "conflict");
    let confirmed = record(root, "Advisory", "nan", "user", "interview");
    assert_eq!(confirmed["fact"]["status"], "confirmed");
    assert_eq!(confirmed["fact"]["confidence"], 1.0);
    assert_eq!(confirmed["fact"]["alternatives"], json!([]));
    assert_eq!(intake(root, "status", &[])["next_question_count"], 2);
    let saved = std::fs::read_to_string(file).unwrap().replace("\r\n", "\n");
    assert!(saved.ends_with("# Notes\n\nKeep --- here.\n"));
}

#[test]
fn intake_cli_refuses_to_replace_unreadable_frontmatter() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let file = folder.path().join(".fpa/intake.md");
    let before = b"---\nbusiness_name: Weather Accounting\n# Missing separator\n";
    std::fs::write(&file, before).unwrap();
    let failed = run(&[
        "intake-record",
        root,
        "--key",
        "business_model",
        "--answer",
        "Advisory",
        "--source-type",
        "user",
    ]);
    assert_eq!(failed.status.code(), Some(1));
    let data = serde_json::from_slice::<Value>(&failed.stdout).unwrap();
    assert_eq!(data["error"]["type"], "invalid_intake_fact");
    assert!(
        data["error"]["message"]
            .as_str()
            .unwrap()
            .ends_with("missing closing frontmatter delimiter")
    );
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

fn register_ledger(root: &str) {
    assert!(
        run(&["init", root, "--business-name", "Wexler McGill"])
            .status
            .success()
    );
    assert!(
        run(&[
            "source-register",
            root,
            "--source-id",
            "ledger",
            "--kind",
            "local_file",
            "--location",
            "accounts.csv",
            "--entity",
            "Wexler McGill",
            "--currency",
            "AUD",
            "--extraction-method",
            "synthetic",
        ])
        .status
        .success()
    );
    assert!(
        run(&[
            "mapping-register",
            root,
            "--source-id",
            "ledger",
            "--source-value",
            "Sales",
            "--target",
            "revenue",
        ])
        .status
        .success()
    );
}

fn reject_non_finite_tolerances(folder: &Path, root: &str) {
    std::fs::write(
        folder.join("months.csv"),
        "Account,Period,Amount\nSales,2026-01,1750\n",
    )
    .unwrap();
    for (flag, value, name) in [
        ("--tolerance", "NaN", "tolerance"),
        ("--abs-tolerance", "inf", "abs_tolerance"),
    ] {
        let result = run(&[
            "reconcile-source",
            root,
            "--source-id",
            "ledger",
            "--file",
            "months.csv",
            "--period-column",
            "Period",
            flag,
            value,
        ]);
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stderr.is_empty());
        let receipt: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(
            receipt["error"]["message"],
            format!("{name} must be finite")
        );
    }
}

#[test]
fn reconcile_source_returns_control_evidence_on_both_sides_of_the_half_cent_boundary() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    register_ledger(root);
    std::fs::write(
        folder.path().join("accounts.csv"),
        "Account,Amount\nSales,1750\n",
    )
    .unwrap();

    for (control, passed) in [("1750.005", true), ("1750.005000001", false)] {
        let expected = format!(r#"{{"revenue":{control}}}"#);
        let result = run(&[
            "reconcile-source",
            root,
            "--source-id",
            "ledger",
            "--expected-json",
            &expected,
        ]);
        assert_eq!(result.status.code(), Some(i32::from(!passed)));
        assert!(result.stderr.is_empty());
        let receipt: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(receipt["ok"], passed);
        assert_eq!(receipt["data"]["mapped_totals"]["revenue"], 1750.0);
        assert_eq!(
            receipt["data"]["variances"]["revenue"]["within_tolerance"],
            passed
        );
    }

    let result = run(&[
        "reconcile-source",
        root,
        "--source-id",
        "ledger",
        "--tolerance",
        "-.1",
    ]);
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty());
    let usage: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
    assert_eq!(
        usage["error"]["message"],
        "--tolerance must be non-negative"
    );

    reject_non_finite_tolerances(folder.path(), root);
}

fn export(folder: &Path, root: &Path, out: &Path) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
        .current_dir(folder)
        .arg("cash13-from-export")
        .arg(root)
        .args([
            "--balance-sheet=balance.csv",
            "--balance-sheet-date=2026-09-30",
            "--bank-account",
            "090",
            "--window-start",
            "2026W404",
            "--out",
        ])
        .arg(out)
        .output()
        .unwrap()
}

#[test]
fn cash_export_cli_keeps_workspace_metadata_separate_from_file_paths() {
    let folder = tempfile::tempdir().unwrap();
    let metadata = folder.path().join("metadata");
    std::fs::create_dir(&metadata).unwrap();
    std::fs::write(
        folder.path().join("balance.csv"),
        "Code,Account,Amount\n090,Bank,25\n",
    )
    .unwrap();
    let regular = || export(folder.path(), "metadata".as_ref(), "cash.yaml".as_ref());
    let result = regular();
    assert!(result.status.success(), "{result:?}");
    assert!(result.stderr.is_empty());
    let receipt: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(receipt["data"]["opening_cash"], 25.0);
    assert_eq!(receipt["data"]["window_start"], "2026-10-01");
    let path = folder.path().join("cash.yaml");
    let original = std::fs::read(&path).unwrap();
    let refused = regular();
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stderr.is_empty());
    let error: serde_json::Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(error["error"]["type"], "invalid_export");
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(std::fs::read_dir(metadata).unwrap().count(), 0);

    #[cfg(windows)]
    {
        let extended_root = std::fs::canonicalize(folder.path())
            .unwrap()
            .join("archive.");
        std::fs::create_dir(&extended_root).unwrap();
        let extended_file = extended_root.join("cash.yaml");
        let result = export(folder.path(), &extended_root, &extended_file);
        assert!(result.status.success(), "{result:?}");
        let receipt: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(receipt["root"], extended_root.to_str().unwrap());
        assert_eq!(
            receipt["data"]["config_path"],
            extended_file.to_str().unwrap()
        );
        assert_eq!(std::fs::read(extended_file).unwrap(), original);
    }
}
