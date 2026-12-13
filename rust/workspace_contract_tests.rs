use std::{fs, path::Path};

use au_fpa_pack::{CompanyWorkspace, DEFAULT_INTAKE_QUESTION_LIMIT, IntakeRecord};
use serde_json::{Value, json};

use super::run;

const FIXTURE: &[u8] = b"\xef\xbb\xbfAccount,Amount\r\nRevenue,120\r\nRent,(25)\r\n";

pub(super) fn source(root: &str) {
    assert!(
        run(&["init", root, "--business-name", "Warehouse"])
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
            "actuals.csv",
            "--entity",
            "Warehouse",
            "--currency",
            "AUD",
            "--extraction-method",
            "Fixture",
        ])
        .status
        .success()
    );
    for (account, target) in [("Revenue", "sales"), ("Rent", "cost.rent")] {
        assert!(
            run(&[
                "mapping-register",
                root,
                "--source-id",
                "ledger",
                "--source-value",
                account,
                "--target",
                target,
            ])
            .status
            .success()
        );
    }
    fs::write(Path::new(root).join("actuals.csv"), FIXTURE).unwrap();
}

fn scaffold(root: &str) -> [&str; 12] {
    [
        "connector-scaffold",
        root,
        "--name",
        "ledger",
        "--source-id",
        "ledger",
        "--description",
        "Warehouse control totals",
        "--auth-method",
        "none",
        "--fixture",
        "actuals.csv",
    ]
}

fn ready(workspace: &CompanyWorkspace) {
    loop {
        let questions = workspace
            .intake()
            .unwrap()
            .next_questions(DEFAULT_INTAKE_QUESTION_LIMIT);
        if questions.is_empty() {
            return;
        }
        for question in questions {
            workspace
                .record_intake(IntakeRecord {
                    key: question.key.into(),
                    answer: "From the warehouse operating plan".into(),
                    source_type: "user".into(),
                    sources: vec!["Warehouse plan".into()],
                    confidence: None,
                    topic: None,
                    question: None,
                })
                .unwrap();
        }
    }
}

#[test]
fn scaffold_checks_saved_controls_before_install_or_overwrite() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    source(root);
    let fixture = company.path().join("actuals.csv");
    let bundle = company.path().join("connectors/generated/ledger");
    let wide = "Account,Amount\nRevenue,140737488355328.01\n";
    let mut args = scaffold(root).to_vec();
    let refused = |args: &[&str]| {
        let output = run(args);
        assert!(!output.status.success());
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            report["error"]["message"]
                .as_str()
                .unwrap()
                .contains("saved control totals"),
            "{report}"
        );
    };
    fs::write(&fixture, wide).unwrap();
    refused(&args);
    assert!(!bundle.exists());
    let valid = "Account,Amount\nRevenue,10000000.005\n";
    fs::write(&fixture, valid).unwrap();
    assert!(run(&args).status.success());
    let manifest = fs::read(bundle.join("connector.yaml")).unwrap();
    fs::write(&fixture, wide).unwrap();
    args.push("--overwrite");
    refused(&args);
    assert_eq!(fs::read(bundle.join("connector.yaml")).unwrap(), manifest);
    assert_eq!(
        fs::read_to_string(bundle.join("fixtures/source.csv")).unwrap(),
        valid
    );
    assert!(
        run(&["connector-validate", root, "--name", "ledger"])
            .status
            .success()
    );
}

#[test]
fn connector_cli_serialises_scaffolds_and_checks_the_frozen_fixture() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    source(root);
    let args = scaffold(root);
    let (first, second) = std::thread::scope(|scope| {
        let left = scope.spawn(|| run(&args));
        let right = scope.spawn(|| run(&args));
        (left.join().unwrap(), right.join().unwrap())
    });
    assert_ne!(
        first.status.success(),
        second.status.success(),
        "{first:?} {second:?}"
    );
    let failed = if first.status.success() {
        second
    } else {
        first
    };
    let receipt: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(receipt["error"]["type"], "connector_scaffold_failed");
    assert!(
        receipt["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already exists")
    );

    let parent = company.path().join("connectors/generated");
    let bundle = parent.join("ledger");
    let fixture = bundle.join("fixtures/source.csv");
    let manifest = bundle.join("connector.yaml");
    let initial = fs::read(&manifest).unwrap();
    assert_eq!(fs::read(&fixture).unwrap(), FIXTURE);
    let text = std::str::from_utf8(&initial).unwrap().replace("\r\n", "\n");
    assert!(text.ends_with("expected_totals:\n  sales: 120.0\n  cost.rent: -25.0\n"));
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
    fs::write(
        bundle.join("run.py"),
        "raise RuntimeError('validation must use the built-in adapter')\n",
    )
    .unwrap();
    let validated = run(&["connector-validate", root, "--name", "ledger"]);
    assert!(validated.status.success(), "{validated:?}");
    let receipt: Value = serde_json::from_slice(&validated.stdout).unwrap();
    assert_eq!(receipt["data"]["command"][0], "builtin:account-amount-csv");
    assert_eq!(receipt["data"]["passed"], true);
    let listed = run(&["connector-list", root, "--source-id", "ledger"]);
    let receipt: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(receipt["data"]["connector_count"], 1);

    fs::remove_file(&fixture).unwrap();
    let missing = run(&["connector-validate", root, "--name", "ledger"]);
    assert!(!missing.status.success());
    let receipt: Value = serde_json::from_slice(&missing.stdout).unwrap();
    assert!(
        receipt["error"]["message"]
            .as_str()
            .unwrap()
            .contains("connector fixture not found")
    );
    assert_eq!(fs::read(&manifest).unwrap(), initial);
    assert!(!fixture.exists());

    fs::write(&fixture, "Account,Amount\nRevenue,15\nRent,(25)\n").unwrap();
    let failed = run(&["connector-validate", root, "--name", "ledger"]);
    assert_eq!(failed.status.code(), Some(1));
    let receipt: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(
        receipt["data"]["reconciliation"]["variances"]["sales"]["variance"],
        -105.0
    );
    assert_eq!(fs::read(&manifest).unwrap(), initial);

    let mut options = args.to_vec();
    options.push("--overwrite");
    assert!(run(&options).status.success());
    assert_eq!(fs::read(&fixture).unwrap(), FIXTURE);
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
}

#[test]
fn connector_reads_refuse_malformed_saved_manifests_without_writes() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    source(root);
    assert!(run(&scaffold(root)).status.success());
    let workspace = CompanyWorkspace::open(company.path()).unwrap().unwrap();
    let bundle = company.path().join("connectors/generated/ledger");
    let manifest = bundle.join("connector.yaml");
    let valid = serde_json::to_value(&workspace.connectors().unwrap()[0]).unwrap();
    for (field, value, diagnostic) in [
        ("description", json!(" "), "must not be empty"),
        (
            "source_amount_column",
            json!("Account"),
            "columns must differ",
        ),
        (
            "auth_method",
            json!("unknown"),
            "invalid connector authentication method",
        ),
        ("schema_version", json!(1), "expected a version 2"),
        (
            "fixture_path",
            json!("fixtures/drive:name.csv"),
            "path must be portable",
        ),
        (
            "expected_totals",
            json!({}),
            "expected totals need non-empty names",
        ),
        ("name", json!("wrong-name"), "contains manifest for"),
    ] {
        let mut invalid = valid.clone();
        invalid[field] = value;
        let saved = serde_json::to_vec(&invalid).unwrap();
        fs::write(&manifest, &saved).unwrap();
        for refusal in [
            workspace.connectors().unwrap_err(),
            workspace.validate_connector("ledger").unwrap_err(),
        ] {
            assert!(refusal.contains(diagnostic), "{field}: {refusal}");
        }
        assert_eq!(fs::read(&manifest).unwrap(), saved);
        assert_eq!(
            fs::read(bundle.join("fixtures/source.csv")).unwrap(),
            FIXTURE
        );
    }
    fs::rename(&manifest, bundle.join("invalid-connector.yaml")).unwrap();
    assert!(
        workspace
            .connectors()
            .unwrap_err()
            .contains("manifest not found")
    );
}

#[test]
fn connector_listing_waits_for_the_bundle_publication_lock() {
    use std::{
        process::{Command, Stdio},
        thread,
        time::Duration,
    };

    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    source(root);
    assert!(run(&scaffold(root)).status.success());
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(company.path().join(".fpa/.registry.lock"))
        .unwrap();
    lock.lock().unwrap();
    let bundle = company.path().join("connectors/generated/ledger");
    let staging = bundle.with_file_name(".previous");
    fs::rename(&bundle, &staging).unwrap();
    let mut reader = Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
        .args(["connector-list", root])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(120));
    let observed = reader.try_wait().unwrap();
    fs::rename(staging, bundle).unwrap();
    drop(lock);
    assert!(
        observed.is_none(),
        "connector listing ran before the writer finished"
    );
    let result = reader.wait_with_output().unwrap();
    assert!(result.status.success());
    let receipt: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(receipt["data"]["connector_count"], 1);
}

#[test]
fn onboarding_cli_preserves_an_edited_profile_and_doctor_reports_all_failures() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    let memory = company.path().join(".fpa");
    assert!(
        run(&["init", root, "--business-name", "Warehouse"])
            .status
            .success()
    );
    let args = [
        "onboarding-render",
        root,
        "--proposal-summary",
        "Review the next quarter",
        "--risk",
        "Late receipts",
    ];
    let incomplete = run(&args);
    let receipt: Value = serde_json::from_slice(&incomplete.stdout).unwrap();
    assert_eq!(receipt["error"]["type"], "onboarding_render_failed");

    let workspace = CompanyWorkspace::open(company.path()).unwrap().unwrap();
    ready(&workspace);
    let profile = memory.join("business-profile.md");
    fs::write(&profile, "Prior evidence\n").unwrap();
    assert_eq!(run(&args).status.code(), Some(1));
    assert_eq!(fs::read(&profile).unwrap(), b"Prior evidence\n");
    let proposal = memory.join("decisions/initial-model-architecture.md");
    assert!(!proposal.exists());
    let mut options = args.to_vec();
    options.push("--overwrite");
    assert!(run(&options).status.success());
    assert!(
        fs::read_to_string(&profile)
            .unwrap()
            .contains("source: Warehouse plan")
    );
    assert!(
        fs::read_to_string(&proposal)
            .unwrap()
            .contains("- [ ] Approved to scaffold")
    );

    assert!(run(&["doctor", root]).status.success());
    let before = fs::read(&profile).unwrap();
    fs::remove_file(memory.join("sources/registry.yaml")).unwrap();
    fs::write(
        memory.join("research/objective.yaml"),
        "metrics: [{name: cash, weight: 0}]",
    )
    .unwrap();
    fs::write(memory.join("forecasts/wrong.yaml"), "[bad").unwrap();
    let report = run(&["doctor", root]);
    assert_eq!(report.status.code(), Some(1));
    let receipt: Value = serde_json::from_slice(&report.stdout).unwrap();
    let data = &receipt["data"];
    assert_eq!(data["error_count"], 3);
    let failed: Vec<_> = data["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|check| check["result"] == "error")
        .map(|check| check["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        failed,
        ["research_objective", "source_registry", "snapshots"]
    );
    assert_eq!(fs::read(profile).unwrap(), before);
}

#[test]
fn doctor_distinguishes_duplicate_metrics_and_hard_checks() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    assert!(
        run(&["init", root, "--business-name", "Warehouse"])
            .status
            .success()
    );
    let objective = company.path().join(".fpa/research/objective.yaml");
    for (contents, expected) in [
        (
            "metrics: [{name: cash, weight: 1}, {name: cash, weight: 2}]",
            "objective metric names must be unique",
        ),
        (
            "metrics: [{name: cash, weight: 1}]\nhard_checks: [reconciled, reconciled]",
            "hard check names must be unique",
        ),
    ] {
        fs::write(&objective, contents).unwrap();
        let report = run(&["doctor", root]);
        assert_eq!(report.status.code(), Some(1));
        let receipt: Value = serde_json::from_slice(&report.stdout).unwrap();
        assert_eq!(receipt["data"]["error_count"], 1);
        let check = receipt["data"]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|check| check["name"] == "research_objective")
            .unwrap();
        assert_eq!(check["result"], "error");
        assert_eq!(check["details"], expected);
        assert_eq!(fs::read_to_string(&objective).unwrap(), contents);
    }
}

#[cfg(unix)]
#[test]
fn linked_fixture_and_decision_directory_leave_existing_files_intact() {
    use std::os::unix::fs::symlink;

    let scratch = tempfile::tempdir().unwrap();
    let company = scratch.path().join("company");
    let root = company.to_str().unwrap();
    source(root);
    let workspace = CompanyWorkspace::open(&company).unwrap().unwrap();
    ready(&workspace);
    let args = scaffold(root);
    assert!(run(&args).status.success());
    let fixture = company.join("connectors/generated/ledger/fixtures/source.csv");
    let outside = scratch.path().join("unrelated.csv");
    fs::write(&outside, FIXTURE).unwrap();
    fs::remove_file(&fixture).unwrap();
    symlink(&outside, &fixture).unwrap();
    assert_eq!(
        run(&["connector-validate", root, "--name", "ledger"])
            .status
            .code(),
        Some(1)
    );
    let mut options = args.to_vec();
    options.push("--overwrite");
    assert_eq!(run(&options).status.code(), Some(1));
    assert!(
        fs::symlink_metadata(&fixture)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read(&outside).unwrap(), FIXTURE);

    symlink(
        company.join("connectors/generated/ledger"),
        company.join("connectors/generated/linked"),
    )
    .unwrap();
    let report = run(&["doctor", root]);
    let receipt: Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(receipt["data"]["error_count"], 1);
    assert!(
        receipt["data"]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|check| {
                check["name"] == "generated_connector_contracts" && check["result"] == "error"
            })
    );

    let memory = company.join(".fpa");
    let profile = memory.join("business-profile.md");
    let original = fs::read(&profile).unwrap();
    let outside = scratch.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::remove_dir(memory.join("decisions")).unwrap();
    symlink(&outside, memory.join("decisions")).unwrap();
    assert_eq!(
        run(&[
            "onboarding-render",
            root,
            "--proposal-summary",
            "Ready",
            "--overwrite"
        ])
        .status
        .code(),
        Some(1)
    );
    assert_eq!(fs::read(&profile).unwrap(), original);
    assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
}
