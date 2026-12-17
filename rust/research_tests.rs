use std::{fs, path::Path, process::Output};

use serde_json::{Value, json};
use tempfile::TempDir;

use super::run;

fn setup() -> TempDir {
    let workspace = tempfile::tempdir().unwrap();
    success(&[
        "init",
        workspace.path().to_str().unwrap(),
        "--business-name",
        "Fixture Company",
    ]);
    workspace
}

fn file(root: &Path, name: &str, value: &Value) -> String {
    let path = root.join(name);
    fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
    path.to_str().unwrap().into()
}

fn success(args: &[&str]) -> Value {
    let output = run(args);
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn refused(output: Output, message: &str) {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(message),
        "{output:?}"
    );
}

fn evidence() -> Value {
    json!({
        "champion_metrics": {"error": 100, "retention": 0},
        "challenger_metrics": {"error": 70, "retention": 1},
        "checks": [{"name": "ties", "result": "pass"}],
        "champion_complexity": 1,
        "challenger_complexity": 3
    })
}

fn objective(root: &Path) {
    let objective = file(
        root,
        "objective.yaml",
        &json!({
            "metrics": [
                {"name": "error", "weight": 1.7e308},
                {"name": "retention", "weight": 1.7e308, "direction": "higher"}
            ],
            "hard_checks": ["ties"],
            "min_improvement": 0.05,
            "complexity_penalty": 0.01,
            "max_metric_regression": 0.2
        }),
    );
    let root = root.to_str().unwrap();
    let args = ["research-objective", root];
    let updated = success(&[args[0], args[1], "--replace", &objective]);
    assert_eq!(success(&args), updated);
}

fn epoch(evaluation: Value) -> Value {
    json!({
        "epoch_id": "test-1",
        "created": "2026-09-01",
        "status": "proposed",
        "hypothesis": "yes",
        "champion_id": "current",
        "challenger_id": "candidate",
        "training_periods": ["2026-06"],
        "holdout_periods": ["2026-07"],
        "checks": evidence()["checks"],
        "evaluation": evaluation
    })
}

#[test]
fn research_commands_refuse_misplaced_overwrite_flags() {
    let workspace = setup();
    let root = workspace.path().to_str().unwrap();
    let input = file(
        workspace.path(),
        "input.yaml",
        &json!({"slug": "input", "created": "2026-12-17", "hypothesis": "Late receipt"}),
    );
    for command in [
        "research-objective",
        "research-evaluate",
        "model-register",
        "experiment-record",
    ] {
        refused(
            run(&[command, root, "--overwrite", &input]),
            &format!("Usage: au-fpa-pack {command} "),
        );
    }
    assert!(
        !workspace
            .path()
            .join(".fpa/experiments/input.experiment.yaml")
            .exists()
    );
}

#[test]
fn research_scores_raw_regressions_and_finite_large_weights() {
    let workspace = setup();
    let root = workspace.path();
    objective(root);
    let root_text = root.to_str().unwrap();
    let mut input = evidence();
    let evaluated = success(&[
        "research-evaluate",
        root_text,
        &file(root, "evidence.yaml", &input),
    ]);
    assert_eq!(
        evaluated["per_metric_improvement"],
        json!({"error": 0.3, "retention": 1.0})
    );
    assert_eq!(evaluated["weighted_improvement"], json!(0.65));
    assert_eq!(evaluated["complexity_cost"], json!(0.02));
    assert_eq!(evaluated["promotion_eligible"], true);

    input["challenger_metrics"]["error"] = json!(130);
    let evaluated = success(&[
        "research-evaluate",
        root_text,
        &file(root, "evidence.yaml", &input),
    ]);
    assert!(evaluated["objective_gain"].as_f64().unwrap() > 0.05);
    assert_eq!(evaluated["regression_guard_passed"], false);
    assert_eq!(evaluated["promotion_eligible"], false);

    input["checks"][0]["result"] = "not_run".into();
    let evaluated = success(&[
        "research-evaluate",
        root_text,
        &file(root, "evidence.yaml", &input),
    ]);
    assert_eq!(evaluated["hard_checks_passed"], false);
    assert_eq!(evaluated["promotion_eligible"], false);

    input["champion_metrics"] = json!({});
    refused(
        run(&[
            "research-evaluate",
            root_text,
            &file(root, "evidence.yaml", &input),
        ]),
        "missing objective metrics",
    );
}

#[test]
fn research_preserves_records_when_epoch_evidence_is_invalid() {
    let workspace = setup();
    let root = workspace.path();
    objective(root);
    let root_text = root.to_str().unwrap();
    let evaluated = success(&[
        "research-evaluate",
        root_text,
        &file(root, "evidence.yaml", &evidence()),
    ]);
    let mut input = epoch(evaluated);
    let path = file(root, "epoch.yaml", &input);
    let saved = success(&["research-epoch-record", root_text, &path]);
    assert_eq!(success(&["research-epoch-list", root_text]), json!([saved]));
    let record = root.join(".fpa/research/test-1.epoch.yaml");
    let prior = fs::read(&record).unwrap();
    refused(run(&["research-epoch-record", root_text, &path]), "exists");

    input["holdout_periods"] = json!([" 2026-06 "]);
    let path = file(root, "epoch.yaml", &input);
    refused(
        run(&["research-epoch-record", root_text, &path, "--overwrite"]),
        "must not overlap",
    );
    assert_eq!(fs::read(&record).unwrap(), prior);
}

#[test]
fn research_accepts_a_finite_relative_change_across_large_opposite_values() {
    let workspace = setup();
    let root = workspace.path();
    objective(root);
    let root_text = root.to_str().unwrap();
    let path = root.join("evidence.yaml");
    let evaluate = |champion, challenger| {
        fs::write(
            &path,
            format!(
                "champion_metrics: {{error: {champion}, retention: -1.0e+308}}\n\
                 challenger_metrics: {{error: {challenger}, retention: 1.0e+308}}\n\
                 checks: [{{name: ties, result: pass}}]\n"
            ),
        )
        .unwrap();
        success(&["research-evaluate", root_text, path.to_str().unwrap()])
    };
    let evaluated = evaluate("1.0e+308", "-1.0e+308");
    assert_eq!(
        evaluated["per_metric_improvement"],
        json!({"error": 1.0, "retention": 1.0})
    );
    assert_eq!(evaluated["promotion_eligible"], true);

    let evaluated = evaluate("-1.0e+308", "1.0e+308");
    assert_eq!(evaluated["per_metric_improvement"]["error"], -1.0);
    assert_eq!(evaluated["regression_guard_passed"], false);
    assert_eq!(evaluated["promotion_eligible"], false);
}

#[test]
fn research_replays_the_raw_guard_even_when_the_score_stays_positive() {
    use au_fpa_pack::{
        EpochEvidence, ModelRegistry, ResearchEpoch, ResearchObjective, evaluate_challenger,
    };

    for (direction, baseline) in [("lower", -1e308), ("higher", 1e308)] {
        let mut objective: ResearchObjective = serde_json::from_value(json!({
            "metrics": [
                {"name": "error", "weight": 1, "direction": direction},
                {"name": "loss", "weight": 3}
            ],
            "max_metric_regression": 2.0_f64.next_down()
        }))
        .unwrap();
        let inputs = || -> EpochEvidence {
            serde_json::from_value(json!({
                "champion_metrics": {"error": baseline, "loss": 1},
                "challenger_metrics": {"error": -baseline, "loss": 0},
                "checks": evidence()["checks"]
            }))
            .unwrap()
        };
        let refused = evaluate_challenger(&objective, inputs()).unwrap();
        assert_eq!(refused.objective_gain, 0.5);
        assert!(!refused.regression_guard_passed && !refused.promotion_eligible);
        objective.max_metric_regression = Some(2.0);
        let eligible = evaluate_challenger(&objective, inputs()).unwrap();
        assert!(eligible.regression_guard_passed && eligible.promotion_eligible);
        let record = epoch(serde_json::to_value(&eligible).unwrap());
        let mut saved: ResearchEpoch = serde_json::from_value(record).unwrap();
        let evaluation = saved.evaluation.as_mut().unwrap();
        assert_eq!(evaluation.objective_gain, 0.5);
        assert_eq!(
            evaluation.per_metric_improvement,
            refused.per_metric_improvement
        );
        evaluation.challenger_metrics["error"] = -1.7e308_f64.copysign(baseline);
        let mut registry = ModelRegistry::default();
        let approval = serde_json::from_value(json!({
            "challenger_id":"candidate", "approved_by":"Synthetic reviewer", "approved_at":"2026-12-13"
        })).unwrap();
        assert!(
            registry
                .promote_challenger(&saved, &objective, approval)
                .unwrap_err()
                .contains("does not reproduce")
        );
    }
}

fn candidate_epoch(root: &Path) -> Value {
    objective(root);
    let root_text = root.to_str().unwrap();
    let registry = root.join(".fpa/models/registry.yaml");
    fs::write(&registry, r#"{"champion":{"model_id":"current","created":"2026-08-31","artifact":"models/current.yaml"}}"#).unwrap();
    let version = file(
        root,
        "candidate.yaml",
        &json!({
            "model_id": "candidate", "created": "2026-09-01", "artifact": "models/candidate.yaml", "source_epoch": "test-1"
        }),
    );
    let registered = success(&["model-register", root_text, &version]);
    assert_eq!(registered["champion"]["model_id"], "current");
    assert_eq!(registered["challengers"][0]["model_id"], "candidate");
    let evaluated = success(&[
        "research-evaluate",
        root_text,
        &file(root, "evidence.yaml", &evidence()),
    ]);
    epoch(evaluated)
}

fn check_approval(root: &Path, proposed: &mut Value) -> String {
    let root_text = root.to_str().unwrap();
    let registry = root.join(".fpa/models/registry.yaml");
    let epoch_file = root.join(".fpa/research/test-1.epoch.yaml");
    let mut approval =
        json!({"challenger_id": "candidate", "approved_by": "", "approved_at": "2026-09-02"});
    let approval_file = file(root, "approval.yaml", &approval);
    let promote = ["model-promote", root_text, "test-1", &approval_file];
    success(&[
        "research-epoch-record",
        root_text,
        &file(root, "epoch.yaml", proposed),
    ]);
    let prior = fs::read(&epoch_file).unwrap();
    let prior_registry = fs::read(&registry).unwrap();

    refused(run(&promote), "requires approved_by");
    assert_eq!(fs::read(&epoch_file).unwrap(), prior);
    assert_eq!(fs::read(&registry).unwrap(), prior_registry);
    approval["approved_by"] = "Fixture Reviewer".into();
    file(root, "approval.yaml", &approval);

    let valid_cost = proposed["evaluation"]["complexity_cost"].clone();
    proposed["evaluation"]["complexity_cost"] = 0.into();
    success(&[
        "research-epoch-record",
        root_text,
        &file(root, "epoch.yaml", proposed),
        "--overwrite",
    ]);
    let mismatched = fs::read(&epoch_file).unwrap();
    refused(run(&promote), "stored evaluation does not reproduce");
    assert_eq!(fs::read(&epoch_file).unwrap(), mismatched);
    assert_eq!(fs::read(&registry).unwrap(), prior_registry);

    proposed["evaluation"]["complexity_cost"] = valid_cost;
    success(&[
        "research-epoch-record",
        root_text,
        &file(root, "epoch.yaml", proposed),
        "--overwrite",
    ]);
    approval_file
}

#[test]
fn research_requires_recorded_approval_and_serialises_competing_promotions() {
    let workspace = setup();
    let root = workspace.path();
    let root_text = root.to_str().unwrap();
    let registry = root.join(".fpa/models/registry.yaml");
    let epoch_file = root.join(".fpa/research/test-1.epoch.yaml");
    let mut proposed = candidate_epoch(root);
    let approval_file = check_approval(root, &mut proposed);
    let promote = ["model-promote", root_text, "test-1", &approval_file];
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| run(&promote));
        let second = scope.spawn(|| run(&promote));
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_ne!(first.status.success(), second.status.success());
    refused(
        if first.status.success() {
            second
        } else {
            first
        },
        "requires a proposed",
    );
    let promoted = success(&["model-registry", root_text]);
    assert_eq!(promoted["champion"]["model_id"], "candidate");
    assert_eq!(promoted["retired"][0]["model_id"], "current");
    assert_eq!(promoted["promotions"][0]["approved_by"], "Fixture Reviewer");
    assert_eq!(promoted["promotions"].as_array().unwrap().len(), 1);
    assert_eq!(
        success(&["research-epoch-list", root_text])[0]["status"],
        "promoted"
    );
    let approved_epoch = fs::read(&epoch_file).unwrap();
    let approved_registry = fs::read(&registry).unwrap();
    proposed["notes"] = "changed evidence".into();
    refused(
        run(&[
            "research-epoch-record",
            root_text,
            &file(root, "epoch.yaml", &proposed),
            "--overwrite",
        ]),
        "promoted research epochs are immutable",
    );
    assert_eq!(fs::read(&epoch_file).unwrap(), approved_epoch);
    assert_eq!(fs::read(&registry).unwrap(), approved_registry);
}

#[test]
fn research_preserves_legacy_promotions_and_refuses_a_status_without_approval() {
    let workspace = setup();
    let root = workspace.path();
    objective(root);
    let root_text = root.to_str().unwrap();
    let evaluated = success(&[
        "research-evaluate",
        root_text,
        &file(root, "evidence.yaml", &evidence()),
    ]);
    let mut record = epoch(evaluated);
    record["status"] = "promoted".into();
    refused(
        run(&[
            "research-epoch-record",
            root_text,
            &file(root, "epoch.yaml", &record),
        ]),
        "record an approved promotion with model-promote",
    );
    let legacy = root.join(".fpa/research/test-1.epoch.yaml");
    assert!(!legacy.exists());
    let bytes = serde_json::to_vec(&record).unwrap();
    fs::write(&legacy, &bytes).unwrap();
    assert_eq!(
        success(&["research-epoch-list", root_text])[0]["status"],
        "promoted"
    );
    record["status"] = "discarded".into();
    refused(
        run(&[
            "research-epoch-record",
            root_text,
            &file(root, "epoch.yaml", &record),
            "--overwrite",
        ]),
        "promoted research epochs are immutable",
    );
    assert_eq!(fs::read(legacy).unwrap(), bytes);
}
