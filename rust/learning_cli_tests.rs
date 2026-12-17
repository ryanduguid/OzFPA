use super::run;
use serde_json::{Value, json};
use std::fs;

fn record_rent(root: &str) {
    let request = [
        "correction-record",
        root,
        "--slug",
        "warehouse-rent",
        "--type",
        "parametric",
        "--target",
        "Division---A",
        "--date",
        "2026-12-02",
        "--notes",
        "# Warehouse Rent",
        "--override-path",
        "expenses.0.amount",
        "--override-value",
        "12.5",
    ];
    let (first, second) = std::thread::scope(|scope| {
        let left = scope.spawn(|| run(&request));
        let right = scope.spawn(|| run(&request));
        (left.join().unwrap(), right.join().unwrap())
    });
    assert_ne!(
        first.status.success(),
        second.status.success(),
        "{first:?}, {second:?}"
    );
}

fn check_target_quoting(company: &std::path::Path, root: &str) {
    let long_unicode = format!("{}café", "cash ".repeat(24));
    let correction_dir = company.join(".fpa/corrections");
    for (slug, target, expected) in [
        (
            "split-lines",
            "line 1\n\nline 2",
            "target: 'line 1\n\n\n  line 2'\n".to_owned(),
        ),
        (
            "split-unicode",
            &long_unicode,
            format!(
                "target: \"{}cash\\\n  \\ {}caf\\xE9\"\n",
                "cash ".repeat(14),
                "cash ".repeat(9)
            ),
        ),
    ] {
        assert!(
            run(&[
                "correction-record",
                root,
                "--slug",
                slug,
                "--type",
                "context",
                "--target",
                target,
                "--date",
                "2026-12-02",
            ])
            .status
            .success()
        );
        let contents = std::fs::read_to_string(correction_dir.join(format!("{slug}.md"))).unwrap();
        assert!(
            contents.replace("\r\n", "\n").contains(&expected),
            "{contents:?}"
        );
    }
}

fn check_context(company: &std::path::Path, root: &str) {
    let context = run(&[
        "context-pack",
        root,
        "--task",
        "warehouse rent",
        "--category",
        "corrections",
    ]);
    let data: Value = serde_json::from_slice(&context.stdout).unwrap();
    assert_eq!(data["data"]["hit_count"], 1);
    assert!(
        data["data"]["pack"]
            .as_str()
            .unwrap()
            .contains("corrections/warehouse-rent.md")
    );
    let fallback = company.join(".fpa/decisions/ß-covenant.md");
    std::fs::write(&fallback, "Covenant evidence for the month.").unwrap();
    let context = run(&[
        "context-pack",
        root,
        "--task",
        "covenant",
        "--category",
        "decisions",
    ]);
    let data: Value = serde_json::from_slice(&context.stdout).unwrap();
    assert!(
        data["data"]["pack"]
            .as_str()
            .unwrap()
            .contains("## Ss Covenant")
    );
    assert_eq!(
        run(&["context-pack", root, "--task", "rent", "--limit", "0"])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn learning_cli_preserves_correction_history_and_reads_legacy_records() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    record_rent(root);
    let file = company.path().join(".fpa/corrections/warehouse-rent.md");
    let saved = std::fs::read_to_string(&file)
        .unwrap()
        .replace("\r\n", "\n");
    assert_eq!(
        saved,
        "---\ntype: parametric\ntarget: Division---A\nstatus: open\ndate: '2026-12-02'\noverride:\n  path: expenses.0.amount\n  value: 12.5\n---\n# Warehouse Rent\n"
    );
    let listed = run(&["correction-list", root, "--status", "open"]);
    let data: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(data["data"]["corrections"][0]["target"], "Division---A");
    check_target_quoting(company.path(), root);
    check_context(company.path(), root);
    let legacy = company.path().join(".fpa/corrections/legacy.md");
    std::fs::write(
        &legacy,
        "---\nunknown: Café\ntype: context\ntarget: &flag no\ndate: '2026-12-02'\n---\n",
    )
    .unwrap();
    let listed = run(&["correction-list", root]);
    let error: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(error["error"]["type"], "invalid_correction");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("legacy.md")
    );
    assert_eq!(
        std::fs::read_to_string(&file)
            .unwrap()
            .replace("\r\n", "\n"),
        saved
    );
}

#[test]
fn experiment_record_has_one_creator_and_an_explicit_update() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let input = company.path().join("draft.yaml");
    let draft = "slug: collections\ncreated: '2026-12-17'\nhypothesis: '1:20'\n";
    fs::write(&input, draft).unwrap();
    let command = ["experiment-record", root, input.to_str().unwrap()];
    let (a, b) = std::thread::scope(|s| {
        let first = s.spawn(|| run(&command));
        let second = run(&command);
        (first.join().unwrap(), second)
    });
    assert_ne!(a.status.success(), b.status.success());
    let successful = if a.status.success() { a } else { b };
    let path = company
        .path()
        .join(".fpa/experiments/collections.experiment.yaml");
    assert_eq!(
        serde_json::from_slice::<std::path::PathBuf>(&successful.stdout).unwrap(),
        path
    );
    let before = fs::read(&path).unwrap();
    let saved: Value = yaml_serde::from_slice(&before).unwrap();
    assert_eq!(saved["schema_version"], 1);
    assert_eq!(saved["hypothesis"], "1:20");
    assert_eq!(saved["status"], "draft");
    fs::write(
        &input,
        format!("{draft}status: proposed\nsnapshot: '2026-07'\n"),
    )
    .unwrap();
    assert!(!run(&command).status.success());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(
        run(&[&command[..], &["--overwrite"]].concat())
            .status
            .success()
    );
    let listed = run(&["experiment-list", root, "--status", "proposed"]);
    let data: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(data["data"]["experiments"][0]["snapshot"], "2026-07");
}

fn ratified() -> Value {
    json!({"schema_version":2, "slug":"timing", "created":"2026-12-17",
        "hypothesis":"Cash follows the corrected receipt date.", "status":"accepted",
        "cfo_question":"Which receipts moved?", "rationale":"December export",
        "evidence":["Aged receivables"], "files_changed":["model.yaml"],
        "training_periods":["2025-07"], "holdout_periods":["2026-12"],
        "metrics_before":{"variance":1.0}, "metrics_after":{"variance":1.25e-12},
        "checks":[{"name":"cash", "result":"pass", "details":"balanced"}],
        "decision":{"outcome":"accepted", "decided_by":"Example reviewer",
                    "decided_at":"2026-12-17", "notes":"Illustrative decision"}})
}

#[test]
fn experiment_record_validates_before_replacing_history() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let input = company.path().join("review.yaml");
    let command = [
        "experiment-record",
        root,
        input.to_str().unwrap(),
        "--overwrite",
    ];
    fs::write(&input, ratified().to_string()).unwrap();
    assert!(run(&command).status.success());
    let path = company
        .path()
        .join(".fpa/experiments/timing.experiment.yaml");
    let original = fs::read(&path).unwrap();
    let saved: Value = yaml_serde::from_slice(&original).unwrap();
    for (key, value) in ratified().as_object().unwrap() {
        assert_eq!(saved[key], *value, "{key}");
    }
    for (field, invalid) in [
        ("decision", Value::Null),
        ("status", json!("draft")),
        ("slug", json!("../escape")),
        ("slug", json!("com1")),
        ("checks", json!([{"name":"cash","result":"fail"}])),
        ("evidence", json!([])),
        ("metrics_after", json!({"variance":"NaN"})),
    ] {
        let mut record = ratified();
        record[field] = invalid;
        fs::write(&input, record.to_string()).unwrap();
        let refused = run(&command);
        assert_eq!(refused.status.code(), Some(2), "{field}");
        assert!(refused.stdout.is_empty());
        assert_eq!(fs::read(&path).unwrap(), original);
    }
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn experiment_record_never_follows_a_linked_destination() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let input = company.path().join("proposal.yaml");
    let record = ratified().to_string();
    fs::write(&input, &record).unwrap();
    let path = company
        .path()
        .join(".fpa/experiments/timing.experiment.yaml");
    std::os::unix::fs::symlink(&input, &path).unwrap();
    let output = run(&[
        "experiment-record",
        root,
        input.to_str().unwrap(),
        "--overwrite",
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(path.is_symlink());
    assert_eq!(fs::read_to_string(input).unwrap(), record);
}

#[test]
fn learning_cli_requires_a_decision_on_accepted_experiments() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let memory = company.path().join(".fpa");
    let experiments = memory.join("experiments/roll-forward.experiment.yaml");
    let proposal = "slug: roll-forward\ncreated: '2026-12-02'\nhypothesis: Retain the warehouse delivery schedule\n";
    std::fs::write(&experiments, proposal).unwrap();
    let listed = run(&["experiment-list", root, "--status", "draft"]);
    let data: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(data["data"]["experiments"][0]["slug"], "roll-forward");
    assert_eq!(data["data"]["experiments"][0]["snapshot"], Value::Null);
    std::fs::write(&experiments, format!("{proposal}status: accepted\n")).unwrap();
    let refused = run(&["experiment-list", root, "--status", "draft"]);
    let data: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(data["error"]["type"], "invalid_experiment");
    assert!(
        data["error"]["message"]
            .as_str()
            .unwrap()
            .contains("require a decision")
    );
}

#[test]
fn learning_cli_preserves_the_scorecard_on_failure() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().to_str().unwrap();
    assert!(run(&["init", root]).status.success());
    let memory = company.path().join(".fpa");
    let forecast = "label: 2026-10\ncreated: '2026-11-01'\nassumptions: {}\npredicted: {cash: 10}\nscore:\n  fitness: 0.125\n  per_line: {ebitda: 0.025, cash: -0.01}\n  weights: {ebitda: 0.7, cash: 0.3}\n";
    std::fs::write(memory.join("forecasts/01.yaml"), forecast).unwrap();
    assert!(run(&["scorecard-render", root]).status.success());
    let card = memory.join("scorecard.md");
    let previous = std::fs::read(&card).unwrap();
    assert!(
        String::from_utf8_lossy(&previous)
            .contains("| 2026-10 | 0.1250 | ebitda +2.5%, cash -1.0% |")
    );
    for invalid in [
        forecast.replace("0.125", ".inf"),
        forecast.replace("'2026-11-01'", "2026-11-01"),
        forecast.replace("'2026-11-01'", "!!timestamp '2026-11-01'"),
        forecast.replace(
            "'2026-11-01'",
            "&when # publication date\n  !<tag:yaml.org,2002:timestamp> 2026-11-01",
        ),
        forecast.replace("assumptions: {}", "assumptions: {period: 2026-02-30}"),
        forecast.replace(
            "assumptions: {}",
            "assumptions: {period: 2026-11-01T15:00:00+24:00}",
        ),
    ] {
        std::fs::write(memory.join("forecasts/02.yaml"), invalid).unwrap();
        let refused = run(&["scorecard-render", root]);
        let data: Value = serde_json::from_slice(&refused.stdout).unwrap();
        assert_eq!(data["error"]["type"], "invalid_snapshot");
        assert_eq!(std::fs::read(&card).unwrap(), previous);
    }
    std::fs::write(
        memory.join("forecasts/02.yaml"),
        forecast.replace(
            "assumptions: {}",
            "assumptions: {period: !!timestamp &period 2026-11-01, previous: *period}",
        ),
    )
    .unwrap();
    assert!(run(&["scorecard-render", root]).status.success());
}

#[cfg(unix)]
#[test]
fn learning_cli_keeps_linked_records_outside_its_workspace() {
    let company = tempfile::tempdir().unwrap();
    let root = company.path().join("company");
    let root_text = root.to_str().unwrap();
    assert!(run(&["init", root_text]).status.success());
    let outside = company.path().join("outside.md");
    std::fs::write(
        &outside,
        "# Unregistered cargo receipt\nOutside company memory.",
    )
    .unwrap();
    let memory = root.join(".fpa");
    std::os::unix::fs::symlink(&outside, memory.join("decisions/linked.md")).unwrap();
    let context = run(&["context-pack", root_text, "--task", "unregistered"]);
    let data: serde_json::Value = serde_json::from_slice(&context.stdout).unwrap();
    assert_eq!(data["data"]["hit_count"], 0);
    let scorecard = memory.join("scorecard.md");
    std::fs::remove_file(&scorecard).unwrap();
    std::os::unix::fs::symlink(&outside, &scorecard).unwrap();
    assert_eq!(run(&["scorecard-render", root_text]).status.code(), Some(1));
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "# Unregistered cargo receipt\nOutside company memory."
    );
}
