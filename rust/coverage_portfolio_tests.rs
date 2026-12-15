use std::{fs, path::Path};

use crate::{CompanyWorkspace, best_portfolio_snapshot, load_portfolio, portfolio};

fn write_snapshot(root: &Path, dso: f64, zero_recovered_actual: bool) {
    CompanyWorkspace::initialize(root, "Acme").unwrap();
    let ws = CompanyWorkspace::open(root).unwrap().unwrap();
    let snap = format!(
        r#"{{"label":"s1","created":"2026-06-30","score_lines":["revenue"],"assumptions":{{"name":"On","start_month":"2026-07","horizon_months":1,"tax_rate":0.0,"da_monthly":0.0,"channels":[{{"name":"S","annual_revenue":1200.0,"cogs_pct":0.5,"seasonality":[1,1,1,1,1,1,1,1,1,1,1,1]}}],"opening_balances":{{"cash":0.0}},"working_capital":{{"dso_days":{dso},"dpo_days":0.0,"dio_days":0.0}}}}}}"#
    );
    ws.capture_snapshot("s1", &snap, false).unwrap();
    ws.score_snapshot(
        "s1",
        "actuals:\n  revenue: 100.0\nweights:\n  revenue: 1.0\n",
        true,
    )
    .unwrap();
    if zero_recovered_actual {
        let p = root.join(".fpa").join("forecasts").join("s1.snapshot.yaml");
        let mut val: yaml_serde::Value =
            yaml_serde::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        val["predicted"]["revenue"] = yaml_serde::Value::from(0.0);
        val["score"]["per_line"]["revenue"] = yaml_serde::Value::from(0.0);
        val["score"]
            .as_mapping_mut()
            .unwrap()
            .remove("actual_signs");
        fs::write(&p, crate::snapshot::snapshot_text(&val).unwrap()).unwrap();
    }
}

fn write_manifest(path: &Path, clients: &[&Path]) {
    let mut body = String::from("library: test\nclients:\n");
    for c in clients {
        body.push_str(&format!("- path: '{}'\n  type: retail\n", c.display()));
    }
    fs::write(path, body).unwrap();
}

#[test]
fn portfolio_prior_estimate_and_root_helpers_cover_edges() {
    let dir = tempfile::tempdir().unwrap();
    let no_fc = dir.path().join("no_fc");
    CompanyWorkspace::initialize(&no_fc, "Acme").unwrap();
    fs::remove_dir_all(no_fc.join(".fpa").join("forecasts")).unwrap();
    assert!(best_portfolio_snapshot(&no_fc).unwrap().is_none());

    let _ = portfolio::expand_home(Path::new("~/ozfpa-test-sub"));
    let deep_missing = dir.path().join("missing_a").join("missing_b");
    assert!(portfolio::client_root(&deep_missing).is_ok());

    assert!(portfolio::prior_estimate("d", &[("a", f64::NAN)], 1.0).is_err());
    assert!(portfolio::prior_estimate("d", &[("a", f64::MAX), ("b", f64::MAX)], 1.0).is_err());
    let even = portfolio::prior_estimate("d", &[("a", 10.0), ("b", 20.0)], 1.0)
        .unwrap()
        .unwrap();
    assert_eq!(even.0, 15.0);
    let overflow = [
        ("a", 1.2e308),
        ("b", -1.7e308),
        ("c", 1.2e308),
        ("d", -1.7e308),
        ("e", 1.2e308),
        ("f", 1.2e308),
    ];
    assert!(
        portfolio::prior_estimate("d", &overflow, f64::INFINITY)
            .unwrap_err()
            .contains("median must be finite")
    );
}

#[test]
fn portfolio_validation_covers_missing_plain_and_zero_actual_clients() {
    let dir = tempfile::tempdir().unwrap();
    let deep_missing = dir.path().join("missing_a").join("missing_b");
    let plain_dir = dir.path().join("plain");
    fs::create_dir(&plain_dir).unwrap();
    let zero_act = dir.path().join("zero_act");
    write_snapshot(&zero_act, 30.0, true);
    let manifest = dir.path().join("portfolio.yaml");
    write_manifest(&manifest, &[&deep_missing, &plain_dir, &zero_act]);
    let p = load_portfolio(&manifest).unwrap();
    let val = p
        .validate_prior("retail", "working_capital.dso_days", 1.0)
        .unwrap();
    assert_eq!(val.n_folds, 0);
    assert!(p.find_recurring_skills("retail", 2).unwrap().is_empty());
}

#[test]
fn portfolio_skills_and_mine_priors_reject_invalid_client_records() {
    let dir = tempfile::tempdir().unwrap();
    let bad_skill = dir.path().join("bad_skill");
    fs::create_dir_all(bad_skill.join("skills/generated/s1/SKILL.md")).unwrap();
    let m2 = dir.path().join("p2.yaml");
    write_manifest(&m2, &[&bad_skill]);
    assert!(
        load_portfolio(&m2)
            .unwrap()
            .find_recurring_skills("retail", 1)
            .is_err()
    );

    let bad_ws = dir.path().join("bad_ws");
    CompanyWorkspace::initialize(&bad_ws, "Acme").unwrap();
    fs::write(
        bad_ws.join(".fpa/forecasts/broken.snapshot.yaml"),
        "not: [valid",
    )
    .unwrap();
    let m3 = dir.path().join("p3.yaml");
    write_manifest(&m3, &[&bad_ws]);
    assert!(
        load_portfolio(&m3)
            .unwrap()
            .mine_priors("retail", 1, 1.0)
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn portfolio_covers_unix_skill_and_locked_client_errors() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();

    let u_skill = dir.path().join("u_skill");
    let sf = u_skill
        .join("skills")
        .join("generated")
        .join("s1")
        .join("SKILL.md");
    fs::create_dir_all(sf.parent().unwrap()).unwrap();
    fs::write(&sf, "# skill\n").unwrap();
    fs::set_permissions(&sf, fs::Permissions::from_mode(0o000)).unwrap();
    let m4 = dir.path().join("p4.yaml");
    write_manifest(&m4, &[&u_skill]);
    let res = load_portfolio(&m4)
        .unwrap()
        .find_recurring_skills("retail", 1);
    fs::set_permissions(&sf, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(res.is_err());

    let locked = dir.path().join("locked_client");
    let child = locked.join("child");
    fs::create_dir_all(&child).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let m5 = dir.path().join("p5.yaml");
    write_manifest(&m5, &[&child]);
    let res5 = load_portfolio(&m5);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(res5.is_err());

    let sym_skill = dir.path().join("sym_skill");
    let sdir = sym_skill.join("skills").join("generated").join("s1");
    fs::create_dir_all(&sdir).unwrap();
    symlink(dir.path().join("nope"), sdir.join("SKILL.md")).unwrap();
    let m6 = dir.path().join("p6.yaml");
    write_manifest(&m6, &[&sym_skill]);
    assert!(
        load_portfolio(&m6)
            .unwrap()
            .find_recurring_skills("retail", 1)
            .is_err()
    );
}
