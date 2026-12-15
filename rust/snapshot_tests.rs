use std::{fs, path::Path, sync::Barrier};

use au_fpa_pack::CompanyWorkspace;
use serde_json::{Value, json};

use super::{refused, result, write};

fn initialise(root: &Path) -> &str {
    let root = root.to_str().unwrap();
    result(&["init", root, "--business-name", "Synthetic company"]);
    root
}

fn capture_input() -> Value {
    json!({
        "label": "2026-07-01\u{2028}On",
        "created": "2026-06-30",
        "assumptions": {
            "name": "On", "start_month": "2026-07", "horizon_months": 2,
            "tax_rate": 0.0, "da_monthly": 0.000000000001,
            "channels": [{
                "name": "Service", "annual_revenue": 1200.0, "cogs_pct": 0.5,
                "seasonality": vec![2.0; 12]
            }],
            "opening_balances": {"cash": -400.0},
            "working_capital": {"dso_days": 0.0, "dpo_days": 0.0, "dio_days": 0.0}
        }
    })
}

fn snapshot(root: &Path, slug: &str) -> std::path::PathBuf {
    root.join(".fpa")
        .join("forecasts")
        .join(format!("{slug}.snapshot.yaml"))
}

#[test]
fn captures_and_scores_the_native_model_across_workspace_readers() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let root_cli = initialise(root);
    write(root, "capture.yaml", capture_input().to_string());
    let input = root.join("capture.yaml");
    let input_cli = input.to_str().unwrap();
    let path = snapshot(root, "july");
    let capture = ["snapshot-capture", root_cli, "july", input_cli];
    assert_eq!(
        result(&capture),
        json!({"ending_cash": -300.0, "ebitda": 100.0, "revenue": 200.0, "gross_margin": 0.5}),
    );
    let before = fs::read_to_string(&path).unwrap();
    assert!(before.contains("1.0e-12"), "{before}");
    assert!(before.contains("\"score\": null"));
    assert_eq!(result(&["snapshot-best", root_cli]), Value::Null);
    refused(&capture, "already exists");
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
    write(
        root,
        "actuals.yaml",
        r#"actuals: {ending_cash: -200, ebitda: 100, revenue: 200, gross_margin: 0.5}"#,
    );
    let actuals = root.join("actuals.yaml");
    let command = [
        "snapshot-score",
        root_cli,
        "july",
        actuals.to_str().unwrap(),
    ];
    let score = result(&command);
    assert_eq!(score["fitness"], json!(0.2));
    assert_eq!(score["per_line"]["ending_cash"], json!(-0.5));
    assert_eq!(score["actual_signs"]["ending_cash"], json!(-1));
    assert_eq!(
        result(&["snapshot-recover", path.to_str().unwrap()]),
        json!({"ending_cash": -200.0, "ebitda": 100.0, "revenue": 200.0, "gross_margin": 0.5}),
    );
    assert_eq!(
        result(&["snapshot-best", root_cli]),
        json!({"file": "july.snapshot.yaml", "label": capture_input()["label"],
               "created": "2026-06-30", "fitness": 0.2}),
    );
    let rendered = result(&["scorecard-render", root_cli]);
    assert_eq!(rendered["data"]["snapshot_count"], json!(1));
    assert_eq!(rendered["data"]["scored_count"], json!(1));
    assert_eq!(rendered["data"]["unscored_count"], json!(0));
    let card = fs::read_to_string(root.join(".fpa/scorecard.md")).unwrap();
    assert!(card.contains(
        "| 0.2000 | ending_cash -50.0%, ebitda +0.0%, revenue +0.0%, gross_margin +0.0% |"
    ));
    let scored = fs::read_to_string(&path).unwrap();
    refused(&command, "snapshot already scored");
    assert_eq!(fs::read_to_string(&path).unwrap(), scored);
    result(&[
        "snapshot-capture",
        root_cli,
        "july",
        input_cli,
        "--overwrite",
    ]);
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
}

#[test]
fn aggregates_closed_months_against_the_saved_forecast_without_reforecasting() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let root_cli = initialise(root);
    let mut input = capture_input();
    input["score_lines"] = json!(["revenue", "ending_cash", "gross_margin"]);
    input["forecast_by_month"] = json!({
        "2026-08": {"ending_cash": -50.0, "revenue": 60.0, "gross_profit": 30.0},
        "2026-07": {"revenue": 40.0, "gross_profit": 10.0},
    });
    write(root, "capture.yaml", input.to_string());
    let source = root.join("capture.yaml");
    assert_eq!(
        result(&[
            "snapshot-capture",
            root_cli,
            "external",
            source.to_str().unwrap()
        ]),
        json!({"revenue": 100.0, "ending_cash": -50.0, "gross_margin": 0.4}),
    );
    let path = snapshot(root, "external");
    let before: Value = yaml_serde::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let input = root.join("actuals.yaml");
    let command = [
        "snapshot-score",
        root_cli,
        "external",
        input.to_str().unwrap(),
    ];
    write(
        root,
        "actuals.yaml",
        "actuals_by_month: {2026-08: {ending_cash: -100}}\nweights: {ending_cash: 1}",
    );
    refused(&command, "actual periods must match");
    let stored: Value = yaml_serde::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(stored, before);
    write(
        root,
        "actuals.yaml",
        r#"
weights: {gross_margin: 2, ending_cash: 2, revenue: 0, unused: 0}
actuals_by_month:
  2026-07: {revenue: 40, gross_profit: 20}
  2026-08: {revenue: 40, gross_profit: 20, ending_cash: -100}
"#,
    );
    let score = result(&command);
    assert!((score["fitness"].as_f64().unwrap() - 0.35).abs() < 1e-15);
    assert_eq!(score["per_line"]["ending_cash"], json!(0.5));
    assert_eq!(
        score["weights"],
        json!({"gross_margin": 0.5, "ending_cash": 0.5})
    );
    let saved: Value = yaml_serde::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    for field in ["label", "created", "assumptions", "predicted"] {
        assert_eq!(saved[field], before[field], "{field}");
    }
    let recovered = result(&["snapshot-recover", path.to_str().unwrap()]);
    assert_eq!(
        recovered,
        json!({"ending_cash": -100.0, "gross_margin": 0.5})
    );
    result(&["scorecard-render", root_cli]);
    let card = fs::read_to_string(root.join(".fpa/scorecard.md")).unwrap();
    assert!(
        card.contains("gross_margin -20.0%, ending_cash +50.0%"),
        "{card}"
    );
}

#[test]
fn preserves_python_yaml_metadata_and_refuses_to_replace_a_score_on_invalid_input() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let root_cli = initialise(root);
    let path = snapshot(root, "legacy");
    write(
        root,
        ".fpa/forecasts/legacy.snapshot.yaml",
        r#"
label: '2026-07-01'
created: '2026-06-30'
assumptions:
  metadata:
    date: 2026-06-30
    copied: !!timestamp "2026-06-30T22:45:15Z"
    exact_setting: 1.0e-120
    enabled: off
    literal: 'off'
    opaque: !!binary 0123
    regions: !!set {north: null, south: null}
    readings: !!pairs [{north: 1}, {north: 2}]
    ordered: !!omap [{north: 1}, {south: 2}]
predicted: {ending_cash: 100.0}
"#,
    );
    let evidence = root.join("actuals.yaml");
    let evidence_cli = evidence.to_str().unwrap();
    write(
        root,
        "actuals.yaml",
        "actuals: {ending_cash: 125}\nweights: {ending_cash: 2}",
    );
    assert_eq!(
        result(&["snapshot-score", root_cli, "legacy", evidence_cli])["fitness"],
        json!(0.2),
    );
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains("!!timestamp \"2026-06-30\""));
    assert!(saved.contains("!!timestamp \"2026-06-30T22:45:15Z\""));
    assert!(saved.contains("\"exact_setting\": 1.0e-120"));
    assert!(saved.contains("\"literal\": \"off\""));
    assert!(saved.contains("\"enabled\": false"));
    assert!(saved.contains("!!binary \"0123\""));
    assert!(saved.contains("!!set {"));
    assert!(saved.contains("!!pairs ["));
    assert!(saved.contains("!!omap ["));
    for (invalid, error) in [
        (
            "actuals: {}\nweights: {ending_cash: 1}",
            "finite ending_cash",
        ),
        (
            "actuals: {ending_cash: 0}\nweights: {ending_cash: 1}",
            "nonzero actual",
        ),
        (
            "actuals: {ending_cash: .nan}\nweights: {ending_cash: 1}",
            "finite ending_cash",
        ),
        (
            "actuals: {}\nweights: {revenue: 1}",
            "weighted line revenue missing",
        ),
        ("weights: {ending_cash: 1}", "exactly one"),
        (
            "actuals: {}\nactuals_by_month: {}\nweights: {ending_cash: 1}",
            "exactly one",
        ),
        (
            "actuals_by_month: {2026-07: {ending_cash: 80}}\nweights: {ending_cash: 1}",
            "snapshot calendar: missing field",
        ),
    ] {
        write(root, "actuals.yaml", invalid);
        refused(
            &[
                "snapshot-score",
                root_cli,
                "legacy",
                evidence_cli,
                "--overwrite",
            ],
            error,
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
    }
    write(
        root,
        "actuals.yaml",
        "actuals: {ending_cash: 80}\nweights: {ending_cash: 1}",
    );
    assert_eq!(
        result(&[
            "snapshot-score",
            root_cli,
            "legacy",
            evidence_cli,
            "--overwrite"
        ])["fitness"],
        json!(0.25),
    );
    assert_eq!(
        result(&["snapshot-recover", path.to_str().unwrap()]),
        json!({"ending_cash": 80.0})
    );
}

#[test]
fn rejects_malformed_tagged_metadata_without_changing_the_record() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let root_cli = initialise(root);
    write(
        root,
        "actuals.yaml",
        "actuals: {ending_cash: 125}\nweights: {ending_cash: 1}",
    );
    let evidence = root.join("actuals.yaml");
    for (tag, value) in [
        ("binary", "A"),
        ("set", "[north]"),
        ("pairs", "{north: 1}"),
        ("omap", "[{north: 1, south: 2}]"),
    ] {
        let text = format!(
            "label: Legacy\ncreated: \"2026-06-30\"\nassumptions: {{metadata: !!{tag} {value}}}\npredicted: {{ending_cash: 100.0}}\n",
        );
        write(root, ".fpa/forecasts/broken.snapshot.yaml", &text);
        refused(
            &[
                "snapshot-score",
                root_cli,
                "broken",
                evidence.to_str().unwrap(),
            ],
            &format!("invalid !!{tag} snapshot metadata"),
        );
        assert_eq!(fs::read_to_string(snapshot(root, "broken")).unwrap(), text);
    }
}

#[test]
fn refuses_incomplete_forecast_rows_and_unsafe_or_missing_destinations() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let root_cli = initialise(root);
    let source = root.join("input.yaml");
    let source_cli = source.to_str().unwrap();
    for command in ["snapshot-capture", "snapshot-score"] {
        refused(&[command], "Usage:");
        for slug in ["..", "../outside", "sub\\outside", "NUL", "LPT².forecast"] {
            write(root, "input.yaml", "{}");
            refused(&[command, root_cli, slug, source_cli], "snapshot slug");
        }
        refused(
            &[command, root_cli, "normal", source_cli, "--unknown"],
            "Usage:",
        );
    }
    write(root, "input.yaml", "actuals: {ending_cash: 15}");
    refused(
        &["snapshot-score", root_cli, "absent", source_cli],
        "snapshot not found",
    );
    for (line, rows, error) in [
        (
            "revenue",
            "{2026-07: {revenue: 50}}",
            "forecast periods must match",
        ),
        (
            "revenue",
            "{2026-07: {revenue: 50}, 2026-08: {}}",
            "2026-08 needs a finite revenue",
        ),
        (
            "revenue",
            "{2026-07: {revenue: .inf}, 2026-08: {revenue: 1}}",
            "2026-07 needs a finite revenue",
        ),
        (
            "gross_margin",
            "{2026-07: {revenue: 1.0e-308, gross_profit: 1.0e308},
              2026-08: {revenue: 1.0e-308, gross_profit: 0}}",
            "non-finite forecast aggregate for gross_margin",
        ),
    ] {
        let text = format!(
            "label: Test\ncreated: \"2026-07-01\"\nassumptions: {}\nscore_lines: [{line}]\nforecast_by_month: {rows}\n",
            capture_input()["assumptions"],
        );
        write(root, "input.yaml", text);
        refused(&["snapshot-capture", root_cli, "bad", source_cli], error);
        assert!(!snapshot(root, "bad").exists());
    }
}

#[test]
fn concurrent_capture_and_score_each_have_one_winner() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    initialise(root);
    let capture = capture_input().to_string();
    for (capture, input) in [
        (true, capture.as_str()),
        (
            false,
            "actuals: {ending_cash: -250}\nweights: {ending_cash: 1}",
        ),
    ] {
        let gate = Barrier::new(2);
        let outcomes = std::thread::scope(|scope| {
            let worker = || {
                let workspace = CompanyWorkspace::open(root).unwrap().unwrap();
                gate.wait();
                if capture {
                    workspace
                        .capture_snapshot("shared", input, false)
                        .map(|_| ())
                } else {
                    workspace.score_snapshot("shared", input, false).map(|_| ())
                }
            };
            let first = scope.spawn(worker);
            let second = scope.spawn(worker);
            [first.join().unwrap(), second.join().unwrap()]
        });
        assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 1);
        let refused = outcomes.into_iter().find_map(Result::err).unwrap();
        if capture {
            assert!(refused.contains("already exists"), "{refused}");
        } else {
            assert!(refused.contains("already scored"), "{refused}");
        }
    }
    let file = snapshot(root, "shared");
    assert_eq!(
        result(&["snapshot-recover", file.to_str().unwrap()]),
        json!({"ending_cash": -250.0})
    );
}

#[cfg(unix)]
#[test]
fn refuses_linked_snapshot_files_without_touching_their_targets() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let root_cli = initialise(root);
    write(root, "untouched.yaml", "outside file");
    let outside = root.join("untouched.yaml");
    std::os::unix::fs::symlink(&outside, snapshot(root, "linked")).unwrap();
    write(root, "capture.yaml", capture_input().to_string());
    let input = root.join("capture.yaml");
    refused(
        &[
            "snapshot-capture",
            root_cli,
            "linked",
            input.to_str().unwrap(),
            "--overwrite",
        ],
        "symlink",
    );
    write(root, "actuals.yaml", "actuals: {ending_cash: 10}");
    let actual = root.join("actuals.yaml");
    refused(
        &[
            "snapshot-score",
            root_cli,
            "linked",
            actual.to_str().unwrap(),
        ],
        "symlink",
    );
    assert_eq!(fs::read_to_string(outside).unwrap(), "outside file");
}
