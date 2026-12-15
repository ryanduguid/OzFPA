//! Saved research records must retain the same meaning through both read paths.

use std::fs;

use au_fpa_pack::{
    CompanyWorkspace, EpochStatus, ModelVersion, ResearchEpoch, ResearchObjective,
    evaluate_challenger, load_epoch, load_epochs, load_model_registry, load_research_objective,
    saved_record,
};
use serde_json::json;

const EPOCH: &str = r#"epoch_id: trial-1
created: "2026-09-01"
hypothesis: "Compare monthly receipts"
champion_id: current
challenger_id: candidate
"#;

const EVALUATION: &str = r#"evaluation:
  champion_metrics: {error: 100}
  challenger_metrics: {error: 80}
  per_metric_improvement: {error: 0.2}
  weighted_improvement: 0.2
  complexity_cost: 0
  objective_gain: 0.2
  hard_checks_passed: true
  promotion_eligible: true
"#;

#[test]
fn standalone_objective_keeps_python_numbers_and_rejects_invalid_weights() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("objective.yaml");
    assert!(load_research_objective(&file).is_err());
    for (raw, weight) in [
        ("010", 8.0),
        ("'010'", 10.0),
        ("!!int '010'", 8.0),
        ("1:02", 62.0),
        ("!!float 1:60", 120.0),
        ("0x1_2", 18.0),
        ("1_000", 1000.0),
        ("' 1.25 '", 1.25),
    ] {
        let text = format!("metrics: [{{name: loss, weight: {raw}}}]");
        fs::write(&file, &text).unwrap();
        let value = load_research_objective(&file).unwrap();
        assert_eq!(value.metrics[0].weight, weight, "{raw}");
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
    }
    for raw in ["0o10", "' 1_000 '", ".inf", "0", "-1", "1:60"] {
        fs::write(&file, format!("metrics: [{{name: loss, weight: {raw}}}]")).unwrap();
        assert!(load_research_objective(&file).is_err(), "{raw}");
    }
}

#[test]
fn epoch_directory_reads_only_named_records_in_filename_order() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("research");
    assert!(load_epochs(&dir).unwrap().is_empty());
    fs::create_dir(&dir).unwrap();
    let first = dir.join("a.epoch.yaml");
    let second = dir.join("b.epoch.yaml");
    assert!(load_epoch(&first).is_err());
    fs::write(&second, EPOCH).unwrap();
    fs::write(&first, EPOCH.replace("trial-1", "trial-2")).unwrap();
    fs::write(dir.join("objective.yaml"), "unrelated: [").unwrap();
    let entries = load_epochs(&dir).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].epoch_id, "trial-2");
    assert_eq!(entries[1].epoch_id, "trial-1");
    assert_eq!(load_epoch(&second).unwrap().status, EpochStatus::Generated);
    fs::write(&first, format!("{EPOCH}checks: [[tie, pass, details]]\n")).unwrap();
    fs::write(&second, [0xff]).unwrap();
    let error = load_epochs(&dir).unwrap_err();
    assert!(
        error.contains("a.epoch.yaml") && error.contains("mapping"),
        "{error}"
    );
    assert!(load_epoch(&first).is_err());
    fs::write(&first, EPOCH).unwrap();
    assert!(load_epochs(&dir).is_err());
    assert!(load_epochs(&first).is_err());
}

#[test]
fn evaluation_flags_preserve_false_and_require_recognised_values() {
    let text = format!("{EPOCH}{EVALUATION}");
    let parse = |flag: &str| {
        saved_record::<ResearchEpoch>(&text.replace(
            "promotion_eligible: true",
            &format!("promotion_eligible: {flag}"),
        ))
    };
    for flag in ["true", "1", "1.0", "'yes'", "'T'", "on"] {
        let evaluation = parse(flag).unwrap().evaluation.unwrap();
        assert!(evaluation.promotion_eligible && evaluation.regression_guard_passed);
    }
    for flag in ["false", "0", "0.0", "'OFF'", "'f'", "'0'"] {
        assert!(!parse(flag).unwrap().evaluation.unwrap().promotion_eligible);
    }
    for flag in ["[]", "null", "0.01", "'01'", "'true '", "-1", "2"] {
        assert!(parse(flag).is_err(), "{flag}");
    }
    let flagged = format!("{text}  regression_guard_passed: 'n'\n");
    assert!(
        !saved_record::<ResearchEpoch>(&flagged)
            .unwrap()
            .evaluation
            .unwrap()
            .regression_guard_passed
    );
}

#[test]
fn saved_epochs_need_their_own_evidence_and_distinct_holdouts() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("trial.epoch.yaml");
    for status in ["evaluated", "discarded", "proposed", "promoted"] {
        fs::write(&file, format!("{EPOCH}status: {status}\n")).unwrap();
        let error = load_epoch(&file).unwrap_err();
        assert!(
            error.contains(status) && error.contains("evaluation"),
            "{error}"
        );
    }
    let text = format!("{EPOCH}status: proposed\n{EVALUATION}");
    for extra in [
        "holdout_periods: ['  ']",
        "holdout_periods: [June]\ntraining_periods: [' June ']",
        "checks: [{name: tie, result: pass}, {name: tie, result: fail}]",
    ] {
        fs::write(&file, format!("{text}{extra}\n")).unwrap();
        assert!(load_epoch(&file).is_err(), "{extra}");
    }
    let proposal = format!("{text}holdout_periods: [June]\n");
    fs::write(
        &file,
        proposal.replace("eligible: true", "eligible: 'false'"),
    )
    .unwrap();
    assert!(
        load_epoch(&file)
            .unwrap_err()
            .contains("promotion-eligible")
    );
    fs::write(&file, proposal).unwrap();
    assert_eq!(load_epoch(&file).unwrap().status, EpochStatus::Proposed);
}

#[test]
fn malformed_data_cannot_be_treated_as_an_empty_model_history() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    CompanyWorkspace::initialize(root, "Workshop").unwrap();
    let company = CompanyWorkspace::open(root).unwrap().unwrap();
    let file = root.join(".fpa/models/registry.yaml");
    assert!(
        load_model_registry(&root.join("absent/nested/history.yaml"))
            .unwrap()
            .champion
            .is_none()
    );
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let model = "model_id: one\ncreated: '2026-09-01'\nartifact: plan.yaml";
    for raw in [
        "",
        "# empty",
        "null",
        "[1, null, [], [], []]",
        "champion: [next, date, plan, null, '']",
        "champion: {model_id: one, created: 2026-09-01, artifact: plan}",
        "challengers: [[next, date, plan, null, '']]",
        "promotions: [[a, b, trial, approver, date, '']]",
        "champion: &version {model_id: one, created: date, artifact: plan}\nretired: [*version]",
    ] {
        fs::write(&file, raw).unwrap();
        assert!(load_model_registry(&file).is_err(), "{raw}");
        assert!(company.model_registry().is_err(), "{raw}");
        assert!(
            company
                .register_model(saved_record::<ModelVersion>(model).unwrap())
                .is_err()
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), raw);
    }
    fs::write(
        &file,
        "schema_version: 010\nchampion: {model_id: one, created: '2026-09-01', artifact: '1:20'}",
    )
    .unwrap();
    let registry = load_model_registry(&file).unwrap();
    assert_eq!(registry.schema_version, 8);
    assert_eq!(registry.champion.unwrap().artifact, "1:20");
    assert!(load_model_registry(&file.join("subfile")).is_err());
}

#[cfg(unix)]
#[test]
fn missing_registry_is_distinct_from_an_unreadable_link() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let link = root.path().join("prior");
    symlink("missing", &link).unwrap();
    assert!(load_model_registry(&link).is_err());
    assert!(load_model_registry(&link.join("models.yaml")).is_err());
}

#[test]
fn evidence_must_have_named_metrics_checks_and_finite_complexity() {
    let objective: ResearchObjective =
        saved_record("metrics: [{name: loss, weight: 1}]\nhard_checks: [tie]").unwrap();
    let evidence = json!({"champion_metrics":{"loss":5},"challenger_metrics":{"loss":2},"checks":[{"name":"tie","result":"pass"}]});
    for (key, value, reason) in [
        ("champion_metrics", json!({}), "missing objective metrics"),
        ("checks", json!([]), "missing hard checks"),
        (
            "checks",
            json!([{"name":"tie","result":"pass"},{"name":"tie","result":"pass"}]),
            "unique",
        ),
        ("challenger_complexity", json!(-1), "complexity"),
    ] {
        let mut row = evidence.clone();
        row[key] = value;
        let input = saved_record(&row.to_string()).unwrap();
        assert!(
            evaluate_challenger(&objective, input)
                .unwrap_err()
                .contains(reason)
        );
    }
    let mut input: au_fpa_pack::EpochEvidence = saved_record(&evidence.to_string()).unwrap();
    input.challenger_metrics["loss"] = f64::INFINITY;
    assert!(
        evaluate_challenger(&objective, input)
            .unwrap_err()
            .contains("finite")
    );
    assert!(saved_record::<ResearchObjective>("metrics: [[loss, 1, lower]]").is_err());
    assert!(saved_record::<ResearchObjective>("[[[loss, 1, lower]], [], 0, 0, null]").is_err());
    assert!(
        saved_record::<au_fpa_pack::EpochEvidence>("[{loss: 2}, {loss: 3}, [], 0, 0]").is_err()
    );
}
