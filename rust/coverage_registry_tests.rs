use std::{fs, io, path::Path};

use cap_std::{ambient_authority, fs::Dir};
use indexmap::IndexMap;

#[cfg(unix)]
use crate::coverage_core_tests::non_utf8_os;
use crate::{
    AccountColumns, CompanyWorkspace, ConnectorScaffold, EpochEvaluation, EpochStatus, MappingRule,
    MetricDirection, MetricObjective, ModelApproval, ModelRegistry, ModelVersion, ResearchEpoch,
    ResearchObjective, SourceRecord, model_registry, workspace_connectors,
};

fn sample_objective() -> ResearchObjective {
    ResearchObjective {
        metrics: vec![MetricObjective {
            name: "m".into(),
            weight: 1.0,
            direction: MetricDirection::Lower,
        }],
        hard_checks: vec![],
        min_improvement: 0.0,
        complexity_penalty: 0.1,
        max_metric_regression: None,
    }
}

fn sample_approval(challenger_id: &str, approved_at: &str) -> ModelApproval {
    ModelApproval {
        challenger_id: challenger_id.into(),
        approved_by: "Ryan".into(),
        approved_at: approved_at.into(),
        notes: String::new(),
    }
}

fn sample_epoch() -> ResearchEpoch {
    ResearchEpoch {
        schema_version: 1,
        epoch_id: "ep-1".into(),
        created: "2026-07-01".into(),
        status: EpochStatus::Proposed,
        hypothesis: "h".into(),
        champion_id: "wrong-champ".into(),
        challenger_id: "c2".into(),
        memory_sources: vec![],
        files_changed: vec![],
        training_periods: vec!["2026-06".into()],
        holdout_periods: vec!["2026-07".into()],
        checks: vec![],
        notes: String::new(),
        evaluation: Some(EpochEvaluation {
            champion_metrics: IndexMap::from([("m".into(), 10.0)]),
            challenger_metrics: IndexMap::from([("m".into(), 5.0)]),
            per_metric_improvement: IndexMap::from([("m".into(), 0.5)]),
            weighted_improvement: 0.5,
            complexity_cost: 0.0,
            champion_complexity: None,
            challenger_complexity: None,
            objective_gain: 0.5,
            hard_checks_passed: true,
            regression_guard_passed: true,
            promotion_eligible: true,
        }),
    }
}

fn setup_mapped_workspace(root: &Path) -> CompanyWorkspace {
    CompanyWorkspace::initialize(root, "Acme").unwrap();
    let ws = CompanyWorkspace::open(root).unwrap().unwrap();
    ws.register_source(
        SourceRecord {
            source_id: "src-a".into(),
            kind: "local_file".into(),
            location: "f.csv".into(),
            entity: "Acme".into(),
            currency: "AUD".into(),
            periods: vec!["2026-07".into()],
            extraction_method: "csv".into(),
            refreshed_at: String::new(),
            notes: String::new(),
        },
        false,
    )
    .unwrap();
    ws.register_mapping(
        MappingRule {
            source_id: "src-a".into(),
            source_value: "Sales".into(),
            target: "line1\nline2".into(),
            status: "mapped".into(),
            rationale: String::new(),
        },
        false,
    )
    .unwrap();
    ws
}

#[test]
fn workspace_research_covers_missing_objective_registry_and_epoch_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    CompanyWorkspace::initialize(dir.path(), "Acme").unwrap();
    let ws = CompanyWorkspace::open(dir.path()).unwrap().unwrap();

    let _ = fs::remove_file(
        dir.path()
            .join(".fpa")
            .join("research")
            .join("objective.yaml"),
    );
    assert!(ws.research_objective().is_err());
    let _ = fs::remove_file(dir.path().join(".fpa").join("models").join("registry.yaml"));
    assert!(ws.model_registry().unwrap().champion.is_none());

    ws.replace_research_objective(&sample_objective()).unwrap();
    assert!(
        ws.promote_model("missing-ep", sample_approval("c1", "2026-07-01T00:00:00Z"))
            .is_err()
    );

    fs::create_dir_all(dir.path().join(".fpa").join("research")).unwrap();
    fs::write(
        dir.path().join(".fpa").join("research").join("ep-a.epoch.yaml"),
        "schema_version: 1\nepoch_id: ep-b\ncreated: '2026-07-01'\nstatus: generated\nhypothesis: h\nchampion_id: c0\nchallenger_id: c1\n",
    ).unwrap();
    assert!(
        ws.promote_model("ep-a", sample_approval("c1", "2026-07-01T00:00:00Z"))
            .unwrap_err()
            .contains("does not match its filename")
    );
}

fn sample_registry() -> ModelRegistry {
    let mut reg = ModelRegistry {
        schema_version: 1,
        champion: Some(ModelVersion {
            model_id: "c0".into(),
            created: "2026-07-01".into(),
            artifact: "a.yaml".into(),
            source_epoch: None,
            description: String::new(),
        }),
        challengers: vec![],
        retired: vec![],
        promotions: vec![],
    };
    reg.register_challenger(ModelVersion {
        model_id: "c1".into(),
        created: "2026-07-01".into(),
        artifact: "b.yaml".into(),
        source_epoch: Some("other-ep".into()),
        description: String::new(),
    })
    .unwrap();
    reg
}

#[test]
fn model_registry_covers_duplicate_challenger_and_absent_helper() {
    let dir = tempfile::tempdir().unwrap();
    let mut reg = sample_registry();
    let dup = ModelVersion {
        model_id: "c1".into(),
        created: "2026-07-01".into(),
        artifact: "b.yaml".into(),
        source_epoch: Some("other-ep".into()),
        description: String::new(),
    };
    assert!(reg.register_challenger(dup).is_err());
    assert!(!model_registry::absent(Path::new("")));
    let f = dir.path().join("f.txt");
    fs::write(&f, "x").unwrap();
    assert!(!model_registry::absent(&f.join("nested")));
}

#[test]
fn model_registry_covers_promotion_guard_errors() {
    let obj = sample_objective();
    let mut reg = sample_registry();
    let mut ep = sample_epoch();
    let ok = || sample_approval("c1", "2026-07-01");
    assert!(
        reg.promote_challenger(&ep, &obj, sample_approval("c1", " "))
            .is_err()
    );
    assert!(
        reg.promote_challenger(&ep, &obj, ok())
            .unwrap_err()
            .contains("lacks complexity inputs")
    );
    let eval = ep.evaluation.as_mut().unwrap();
    eval.champion_complexity = Some(1.0);
    eval.challenger_complexity = Some(1.0);
    assert!(
        reg.promote_challenger(&ep, &obj, ok())
            .unwrap_err()
            .contains("epoch champion does not match")
    );
    ep.champion_id = "c0".into();
    assert!(
        reg.promote_challenger(&ep, &obj, sample_approval("missing", "2026-07-01"))
            .unwrap_err()
            .contains("challenger not found")
    );
    assert!(
        reg.promote_challenger(&ep, &obj, ok())
            .unwrap_err()
            .contains("epoch challenger does not match")
    );
    ep.challenger_id = "c1".into();
    assert!(
        reg.promote_challenger(&ep, &obj, ok())
            .unwrap_err()
            .contains("challenger source epoch does not match")
    );
}

fn scaffold_opts(fixture: &Path, overwrite: bool) -> ConnectorScaffold<'_> {
    ConnectorScaffold {
        name: "conn-a",
        source_id: "src-a",
        description: "desc",
        auth_method: "none",
        fixture,
        columns: AccountColumns::default(),
        overwrite,
    }
}

#[test]
fn connectors_and_install_cover_scaffold_rollback_and_finish() {
    let dir = tempfile::tempdir().unwrap();
    let ws = setup_mapped_workspace(dir.path());
    let csv = dir.path().join("f.csv");
    fs::write(&csv, "Account,Amount\nSales,100\n").unwrap();
    assert!(
        ws.scaffold_connector(scaffold_opts(dir.path(), false))
            .is_err()
    );
    ws.scaffold_connector(scaffold_opts(&csv, false)).unwrap();

    let stage_root = tempfile::tempdir().unwrap();
    let parent = Dir::open_ambient_dir(stage_root.path(), ambient_authority()).unwrap();
    let stage_sub = stage_root.path().join("stage1");
    fs::create_dir(&stage_sub).unwrap();
    let stage_dir = Dir::open_ambient_dir(&stage_sub, ambient_authority()).unwrap();
    let (k1, msg) = workspace_connectors::install::rollback_bundle(
        &stage_dir,
        &parent,
        "demo",
        &stage_sub,
        true,
        io::Error::other("f"),
    );
    assert!(k1 && msg.contains("Previous bundle retained"));
    let (k2, _) = workspace_connectors::install::rollback_bundle(
        &stage_dir,
        &parent,
        "demo",
        &stage_sub,
        false,
        io::Error::other("f"),
    );
    assert!(!k2);
    assert!(
        workspace_connectors::install::finish_install(
            stage_dir,
            &stage_sub,
            Err((true, "kept".into()))
        )
        .is_err()
    );
}

#[cfg(unix)]
#[test]
fn connectors_and_install_cover_unix_non_utf8_symlink_and_cleanup_edges() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let ws = setup_mapped_workspace(dir.path());
    let csv = dir.path().join("f.csv");
    fs::write(&csv, "Account,Amount\nSales,100\n").unwrap();
    ws.scaffold_connector(scaffold_opts(&csv, false)).unwrap();
    let gen_dir = dir.path().join("connectors/generated");
    let bad = gen_dir.join("conn-a").join(non_utf8_os(".txt"));
    fs::write(&bad, b"x").unwrap();
    assert!(ws.scaffold_connector(scaffold_opts(&csv, true)).is_err());
    fs::remove_file(&bad).unwrap();

    let bad_dir = gen_dir.join(non_utf8_os(""));
    fs::create_dir(&bad_dir).unwrap();
    assert!(ws.connectors().is_err());
    fs::remove_dir(&bad_dir).unwrap();
    symlink(&csv, gen_dir.join("sym-conn")).unwrap();
    assert!(ws.validate_connector("sym-conn").is_err());
    fs::remove_file(gen_dir.join("sym-conn")).unwrap();

    let stage_root = tempfile::tempdir().unwrap();
    let s2 = stage_root.path().join("stage2");
    let ro = s2.join("locked");
    fs::create_dir_all(&ro).unwrap();
    fs::write(ro.join("f"), b"1").unwrap();
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o500)).unwrap();
    let s2_dir = Dir::open_ambient_dir(&s2, ambient_authority()).unwrap();
    let res =
        workspace_connectors::install::finish_install(s2_dir, &s2, Err((false, "boom".into())));
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        res.unwrap_err()
            .contains("could not remove connector staging directory")
    );

    fs::remove_dir_all(&gen_dir).unwrap();
    symlink(&csv, &gen_dir).unwrap();
    assert!(ws.connectors().is_err());
}
