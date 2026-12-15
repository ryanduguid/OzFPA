//! Check the library boundary even when the CLI rejects a value earlier.
use std::{fs, path::Path};

use au_fpa_pack::{
    CompanyEntrypoint, CompanyWorkspace, Correction, CorrectionOverride, IntakeRecord, saved_record,
};
use serde_json::{Value, json};

fn workspace(root: &Path) -> CompanyWorkspace {
    CompanyWorkspace::initialize(root, "Workshop").unwrap();
    CompanyWorkspace::open(root).unwrap().unwrap()
}

fn accepted() -> Value {
    json!({
        "schema_version": 1,
        "slug": "cash-days",
        "created": "2026-12-01",
        "hypothesis": "A revised collection period will reduce error",
        "status": "accepted",
        "evidence": ["control.csv"],
        "files_changed": ["days.yaml"],
        "checks": [{"name": "balances", "result": "pass"}],
        "decision": {"outcome": "accepted", "decided_by": "Reviewer", "decided_at": "2026-12-10"}
    })
}

#[test]
fn experiment_decisions_require_consistent_evidence_and_unique_passing_checks() {
    let root = tempfile::tempdir().unwrap();
    let company = workspace(root.path());
    let file = root
        .path()
        .join(".fpa/experiments/cash-days.experiment.yaml");
    let duplicate = json!([{"name":"tie","result":"pass"},{"name":"tie","result":"pass"}]);
    for (key, value, reason) in [
        ("slug", json!("Cash Days"), "invalid experiment slug"),
        ("status", json!("approved"), "invalid experiment status"),
        ("status", json!("rejected"), "match decision outcome"),
        ("status", json!("proposed"), "cannot have a decision"),
        ("evidence", json!([]), "require evidence"),
        ("files_changed", json!([]), "require changed files"),
        ("checks", json!([]), "require checks"),
        ("checks", duplicate, "check names must be unique"),
        (
            "checks",
            json!([{"name":"test","result":"fail"}]),
            "all checks to pass",
        ),
        (
            "checks",
            json!([{"name":"test","result":"not_run"}]),
            "all checks to pass",
        ),
        ("schema_version", json!("1.2"), "integer schema version"),
        ("metrics_after", json!({"rent":"_1"}), "finite number"),
    ] {
        let mut experiment = accepted();
        experiment[key] = value;
        let contents = experiment.to_string();
        fs::write(&file, &contents).unwrap();
        let err = company.experiments().unwrap_err();
        assert!(
            err.contains("cash-days.experiment.yaml") && err.contains(reason),
            "{err}"
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), contents);
    }
}

#[test]
fn experiment_reader_accepts_whole_schema_numbers_from_python_workspaces() {
    let root = tempfile::tempdir().unwrap();
    let company = workspace(root.path());
    let file = root
        .path()
        .join(".fpa/experiments/cash-days.experiment.yaml");
    for version in [json!(1), json!("+1.00"), json!("1")] {
        let mut experiment = accepted();
        experiment["schema_version"] = version;
        fs::write(&file, experiment.to_string()).unwrap();
        assert_eq!(company.experiments().unwrap()[0].status, "accepted");
    }
}

fn evidence(answer: &str) -> IntakeRecord {
    IntakeRecord {
        key: "warehouse_days".into(),
        answer: answer.into(),
        source_type: "local_file".into(),
        sources: vec!["review.csv".into()],
        confidence: Some(0.75),
        topic: Some(String::new()),
        question: Some(String::new()),
    }
}

#[test]
fn intake_updates_use_the_last_previous_fact_and_preserve_other_keys() {
    let mut intake = au_fpa_pack::Intake::default();
    intake.record(evidence("10 days")).unwrap();
    intake
        .record(IntakeRecord {
            key: "terms".into(),
            ..evidence("fixed")
        })
        .unwrap();
    let mut newer = intake.facts[0].clone();
    newer.answer = "30 days".into();
    newer.sources = vec!["current.csv".into()];
    intake.facts.push(newer);
    let mut invalid = evidence("60 days");
    invalid.confidence = Some(1.1);
    assert!(intake.record(invalid).is_err());
    assert_eq!(intake.facts.len(), 3);
    intake.record(evidence("45 days")).unwrap();
    assert_eq!(intake.facts.len(), 2);
    assert_eq!(intake.facts[0].key, "terms");
    let changed = &intake.facts[1];
    assert_eq!(changed.answer, "30 days");
    assert_eq!(changed.alternatives, ["45 days"]);
    assert_eq!(changed.status, "conflict");
    assert_eq!(changed.sources, ["current.csv", "review.csv"]);
}

#[test]
fn intake_preserves_notes_and_refuses_invalid_updates_before_writing() {
    let root = tempfile::tempdir().unwrap();
    let company = workspace(root.path());
    let path = root.path().join(".fpa/intake.md");
    fs::remove_file(&path).unwrap();
    assert!(company.intake().unwrap_err().contains("intake not found"));
    fs::write(&path, "Historical notes\r\n").unwrap();
    let intake = company.intake().unwrap();
    assert_eq!(intake.business_name, "Company");
    assert_eq!(intake.notes, "Historical notes");
    assert!(intake.facts.is_empty());
    let written = company.record_intake(evidence("30 days")).unwrap();
    assert_eq!(written.facts[0].topic, "other");
    assert_eq!(written.facts[0].question, "warehouse_days");
    assert_eq!(company.intake().unwrap().notes, intake.notes);
    let before = fs::read(&path).unwrap();
    for (record, diagnostic) in [
        (evidence(" \n"), "empty"),
        (
            IntakeRecord {
                source_type: "unknown".into(),
                ..evidence("27 days")
            },
            "source type",
        ),
        (
            IntakeRecord {
                confidence: Some(f64::NAN),
                ..evidence("40 days")
            },
            "confidence",
        ),
    ] {
        assert!(
            company
                .record_intake(record)
                .unwrap_err()
                .contains(diagnostic)
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn intake_types_match_saved_python_forms_and_refuse_ambiguous_updates() {
    let root = tempfile::tempdir().unwrap();
    let company = workspace(root.path());
    let file = root.path().join(".fpa/intake.md");
    for header in ["", "null", "false", "0", "[]", "\"\""] {
        fs::write(&file, format!("---\n{header}\n---\nPreserved")).unwrap();
        assert_eq!(company.intake().unwrap().notes, "Preserved");
    }
    for (name, expected) in [("'On'", "On"), ("1e-3", "1e-3"), ("0o10", "0o10")] {
        fs::write(
            &file,
            format!("---\nbusiness_name: {name}\nschema_version: 010\n---\n"),
        )
        .unwrap();
        let intake = company.intake().unwrap();
        assert_eq!(intake.business_name, expected);
        assert_eq!(intake.schema_version, 8);
    }
    for header in [
        "[1]",
        "business_name: YES",
        "business_name: 2026-12-01",
        "business_name: 010",
        "business_name: Workshop\nbusiness_name: Owner",
        "facts: [[terms, other, Days, '30', inferred, 0.8, inference, [], []]]",
        "business_name: !unknown value",
        "business_name: !!timestamp []",
    ] {
        let original = format!("---\n{header}\n---\nKeep");
        fs::write(&file, &original).unwrap();
        assert!(
            company.record_intake(evidence("28 days")).is_err(),
            "{header}"
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
    }
}

#[test]
fn intake_distinguishes_merges_from_quoted_metadata_and_literal_answers() {
    let root = tempfile::tempdir().unwrap();
    let company = workspace(root.path());
    let file = root.path().join(".fpa/intake.md");
    for (header, name) in [
        ("\"<<\": {business_name: Metadata}", "Company"),
        ("!!str <<: archived", "Company"),
        ("business_name: '<<'", "<<"),
        ("? '<<' # metadata\n: {business_name: Wrong}", "Company"),
        (
            "meta: &literal '<<'\n? *literal\n: {business_name: Wrong}",
            "Company",
        ),
        ("meta: &literal '<<'\nbusiness_name: *literal", "<<"),
        ("<<: {business_name: Merged}", "Merged"),
        (
            "base: &company {business_name: Merged}\n<<: *company\n'<<': {business_name: Ignored}",
            "Merged",
        ),
    ] {
        fs::write(&file, format!("---\n{header}\n---\nNotes")).unwrap();
        let saved = company.record_intake(evidence("30 days")).unwrap();
        assert_eq!(saved.business_name, name);
        assert_eq!(company.intake().unwrap().business_name, name);
    }
    fs::write(file, "---\nbusiness_name: <<\n---\n").unwrap();
    assert!(company.intake().is_err());
}

#[test]
fn intake_legacy_numbers_keep_their_yaml_types() {
    let root = tempfile::tempdir().unwrap();
    let company = workspace(root.path());
    let file = root.path().join(".fpa/intake.md");
    for (value, version) in [
        ("1:20", 80),
        ("!!int '1:20'", 80),
        ("!!float 1:20", 80),
        ("!!int \"010\"", 8),
        ("!!int |-\n  010", 8),
        ("!!float 1:60", 120),
        ("!!int 1:63:02", 7382),
        ("1_0:30", 630),
        ("-2:03", -123),
        ("0:20.0", 20),
        ("!!int 010", 8),
        ("0x1_2", 18),
        ("1_000", 1000),
    ] {
        fs::write(&file, format!("---\nschema_version: {value}\n---\n")).unwrap();
        assert_eq!(company.intake().unwrap().schema_version, version);
        fs::write(&file, format!("---\nbusiness_name: {value}\n---\n")).unwrap();
        assert!(company.intake().is_err(), "{value}");
    }
    for name in ["0:01", "1:60", "0o10", "a:word", "2026-1-1"] {
        fs::write(&file, format!("---\nbusiness_name: {name}\n---\n")).unwrap();
        assert_eq!(company.intake().unwrap().business_name, name);
    }
}

#[test]
fn correction_fields_round_trip_wrapping_quotes_and_escaped_whitespace() {
    let root = tempfile::tempdir().unwrap();
    let company = workspace(root.path());
    let targets = vec![
        "quoted 'value' with\n\nanother line".to_owned(),
        "ordinary  words and a long description ".repeat(5),
        "ß \x07 \x0b \x1b \0 ".repeat(6),
        "€".repeat(45) + " quoted",
        "1:20".into(),
        "<<".into(),
        "0o10".into(),
    ];
    for (i, target) in targets.iter().enumerate() {
        company
            .record_correction(&Correction {
                slug: format!("terms-{i}"),
                kind: "context".into(),
                target: target.clone(),
                status: "open".into(),
                date: "2026-12-01".into(),
                notes: "Review".into(),
                change: None,
            })
            .unwrap();
    }
    let read = company.corrections().unwrap();
    assert_eq!(
        read.into_iter().map(|c| c.target).collect::<Vec<_>>(),
        targets
    );
}

#[test]
fn corrections_preserve_unquoted_labels_from_earlier_native_writers() {
    let root = tempfile::tempdir().unwrap();
    let company = workspace(root.path());
    let path = root.path().join(".fpa/corrections/terms.md");
    for target in [
        "1:20", "1:20.5", "1:2:3", "<<", "1.0_0", "0x1_2", "0b1_0", "1_2.0",
    ] {
        let text = format!("---\ntype: context\ntarget: {target}\ndate: '2026-12-01'\n---\n");
        fs::write(&path, &text).unwrap();
        assert_eq!(company.corrections().unwrap()[0].target, target);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
}

#[test]
fn intake_parses_saved_confidence_and_identifies_the_invalid_fact() {
    let root = tempfile::tempdir().unwrap();
    let company = workspace(root.path());
    let path = root.path().join(".fpa/intake.md");
    let write = |confidence: &str| {
        let header = format!(
            "---\nfacts:\n- key: terms\n  topic: other\n  question: Days\n  answer: '30'\n  status: inferred\n  source_type: inference\n  confidence: {confidence}\n---\n"
        );
        fs::write(&path, header).unwrap();
        company.intake()
    };
    for (value, expected) in [("'0.95'", 0.95), ("YES", 1.), ("false", 0.)] {
        assert_eq!(write(value).unwrap().facts[0].confidence, expected);
    }
    assert!(
        write("1.2")
            .unwrap_err()
            .contains("invalid intake fact: terms")
    );
    assert!(write("[]").unwrap_err().contains("numeric"));
}

#[test]
fn corrections_validate_before_creation_and_report_broken_delimiters() {
    let root = tempfile::tempdir().unwrap();
    let company = workspace(root.path());
    let file = root.path().join(".fpa/corrections/terms.md");
    for (kind, status, value, reason) in [
        ("bad", "open", 1., "type"),
        ("context", "pending", 1., "status"),
        ("parametric", "open", f64::INFINITY, "finite"),
    ] {
        let record = Correction {
            slug: "terms".into(),
            kind: kind.into(),
            target: "rent".into(),
            status: status.into(),
            date: "2026-12-01".into(),
            notes: "Test".into(),
            change: Some(CorrectionOverride {
                path: "amount".into(),
                value,
            }),
        };
        assert!(
            company
                .record_correction(&record)
                .unwrap_err()
                .contains(reason)
        );
        assert!(!file.exists());
    }
    for (text, reason) in [
        ("no header", "frontmatter is missing"),
        ("---\ntype: context", "closing frontmatter"),
    ] {
        fs::write(&file, text).unwrap();
        let err = company.corrections().unwrap_err();
        assert!(err.contains("terms.md") && err.contains(reason), "{err}");
    }
    fs::write(
        file,
        "---\ntype: context\ntarget: Rent\ndate: '2026-12-01'\n---\n",
    )
    .unwrap();
    assert_eq!(company.corrections().unwrap()[0].status, "open");
}

#[test]
fn malformed_entrypoints_leave_the_existing_command_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let company = workspace(root.path());
    let initial: CompanyEntrypoint = saved_record(
        "name: receipts\nkind: report\ndescription: Monthly receipts\ncommand: [report]\n",
    )
    .unwrap();
    company.register_entrypoint(initial.clone(), false).unwrap();
    let path = root.path().join(".fpa/models/entrypoints.yaml");
    let before = fs::read(&path).unwrap();
    for (change, reason) in [
        (
            CompanyEntrypoint {
                kind: "missing".into(),
                ..initial.clone()
            },
            "unknown entrypoint kind",
        ),
        (
            CompanyEntrypoint {
                command: vec![],
                ..initial
            },
            "at least one argument",
        ),
    ] {
        assert!(
            company
                .register_entrypoint(change, true)
                .unwrap_err()
                .contains(reason)
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}
