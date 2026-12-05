use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{refused, result, saved, write};

const CASH: &str = "opening_balances.cash";
const SNAPSHOT: &str = ".fpa/forecasts/best.snapshot.yaml";

fn cash_snapshot(cash: f64, forecast_cash: f64) -> Value {
    let sign = if forecast_cash < 0.0 { -1 } else { 1 };
    let mut snapshot = saved(
        "synthetic service",
        json!({
            "fitness": 0.0, "per_line": {"ending_cash": 0.0},
            "weights": {"ending_cash": 1.0}, "actual_signs": {"ending_cash": sign}
        }),
    );
    snapshot["assumptions"] = json!({
        "name": "Synthetic service", "start_month": "2026-01", "horizon_months": 1,
        "tax_rate": 0.0, "channels": [{
            "name": "Service", "annual_revenue": 1200.0, "cogs_pct": 0.5, "seasonality": vec![1.0; 12]
        }], "opex": [], "working_capital": {"dso_days": 0.0, "dpo_days": 0.0, "dio_days": 0.0},
        "opening_balances": {"cash": cash}
    });
    snapshot["predicted"] = json!({"ending_cash": forecast_cash});
    snapshot
}

fn manifest(root: &Path, snapshots: &[(&str, Value)]) -> PathBuf {
    let refs: Vec<_> = snapshots
        .iter()
        .enumerate()
        .map(|(index, (kind, snapshot))| {
            let client = root.join(index.to_string());
            // PyYAML requires a decimal point in a floating exponent.
            let encoded = snapshot.to_string().replace("1e+308", "1.0e+308");
            write(&client, SNAPSHOT, encoded);
            json!({"path": client, "type": kind})
        })
        .collect();
    write(
        root,
        "portfolio.yaml",
        json!({"library": "unused", "clients": refs}).to_string(),
    );
    root.join("portfolio.yaml")
}

fn evaluated(manifest: &Path, driver: &str, options: &[&str]) -> Value {
    let mut args = vec![
        "portfolio-validate",
        manifest.to_str().unwrap(),
        "service",
        driver,
    ];
    args.extend_from_slice(options);
    result(&args)
}

fn report(folds: usize, mean: Option<f64>, validated: bool, rejected: usize) -> Value {
    json!({"n_folds": folds, "mean_delta": mean, "validated": validated, "refused_folds": rejected})
}

fn correction(root: &Path, slug: &str, status: &str, driver: &str, value: f64) {
    write(
        root,
        &format!(".fpa/corrections/{slug}.md"),
        format!(
            "---\ntype: parametric\nstatus: {status}\ntarget: Synthetic\ndate: '2026-11-18'\noverride: {{path: '{}', value: {value}}}\n---\n",
            driver
        ),
    );
}

#[test]
fn checks_held_out_clients_against_same_type_peers_and_applies_tolerance() {
    let temp = tempfile::tempdir().unwrap();
    let path = manifest(
        temp.path(),
        &[
            ("service", cash_snapshot(50., 100.)),
            ("service", cash_snapshot(150., 200.)),
            ("retail", cash_snapshot(5_000., 5050.)),
            ("service", cash_snapshot(100., 150.)),
        ],
    );
    assert_eq!(
        evaluated(&path, CASH, &[]),
        report(3, Some(0.375), false, 0)
    );
    assert_eq!(
        evaluated(&path, CASH, &["--tolerance", "0.375"]),
        report(3, Some(0.375), true, 0),
    );
    assert_eq!(
        evaluated(&path, CASH, &["--tolerance", "NaN"]),
        report(3, Some(0.375), false, 0),
    );
    assert_eq!(
        result(&["portfolio-validate", path.to_str().unwrap(), "absent", CASH]),
        report(0, Some(0.), false, 0),
    );
    for args in [["--tolerance", "bad"], ["--unknown", "1"]] {
        refused(
            &[
                "portfolio-validate",
                path.to_str().unwrap(),
                "service",
                CASH,
                args[0],
                args[1],
            ],
            if args[0] == "--tolerance" {
                "tolerance must be a number"
            } else {
                "Usage:"
            },
        );
    }
}

#[test]
fn recovers_negative_actuals_and_rescores_only_positive_weights() {
    let temp = tempfile::tempdir().unwrap();
    let make = |cash, end| {
        let mut snap = cash_snapshot(cash, end);
        snap["predicted"]["gross_margin"] = json!(0.5);
        snap["predicted"]["revenue"] = json!(100.0);
        snap["score"]["weights"] = json!({"ending_cash": 4.0, "gross_margin": 4.0, "revenue": 0.0});
        snap["score"]["per_line"] =
            json!({"ending_cash": 0.0, "gross_margin": 0.0, "revenue": 0.0});
        snap["score"]["actual_signs"] = json!({"ending_cash": -1, "gross_margin": 1, "revenue": 1});
        snap
    };
    let path = manifest(
        temp.path(),
        &[
            ("service", make(-250., -200.)),
            ("service", make(-150., -100.)),
        ],
    );
    assert_eq!(
        evaluated(&path, CASH, &[]),
        report(2, Some(0.375), false, 0)
    );
    let first = temp.path().join("0");
    let mut replaced = make(-250., -200.);
    replaced["score"]["actual_signs"] = Value::Null;
    replaced["score"]["per_line"]["ending_cash"] = json!(0.5);
    write(&first, SNAPSHOT, replaced.to_string());
    assert_eq!(evaluated(&path, CASH, &[]), report(1, Some(0.), false, 0));
}

#[test]
fn evaluates_unambiguous_legacy_actuals() {
    let temp = tempfile::tempdir().unwrap();
    let mut legacy = cash_snapshot(0., 50.);
    legacy["score"]["actual_signs"] = Value::Null;
    legacy["score"]["per_line"]["ending_cash"] = json!(-0.5);
    legacy["score"]["fitness"] = json!(0.5);
    let path = manifest(
        temp.path(),
        &[("service", legacy), ("service", cash_snapshot(50., 100.))],
    );
    assert_eq!(evaluated(&path, CASH, &[]), report(2, Some(0.), true, 0));
}

#[test]
fn unusable_evidence_stays_out_of_the_peer_population() {
    let temp = tempfile::tempdir().unwrap();
    let good = cash_snapshot(100., 150.);
    let mut cases = vec![("service", good.clone()), ("service", good)];
    for (field, replacement) in [
        ("/score/fitness", json!(-1.0)),
        ("/score/weights", json!({"ending_cash": 0.0})),
        ("/score/weights", json!({"ending_cash": -1.0})),
        ("/score/weights", json!({"revenue": 1.0})),
        ("/score/weights", json!({})),
        (
            "/score/weights",
            json!({"ending_cash": 1.0, "revenue": 1.0}),
        ),
        ("/assumptions/opening_balances/cash", json!(null)),
        ("/predicted", json!({})),
        ("/predicted/ending_cash", json!(0.0)),
    ] {
        let mut snap = cash_snapshot(500., 550.);
        *snap.pointer_mut(field).unwrap() = replacement;
        cases.push(("service", snap));
    }
    for weight in [1e-300, 1e308] {
        let mut snap = cash_snapshot(500., 550.);
        snap["score"]["weights"] = json!({"ending_cash": weight, "revenue": 1e308});
        snap["score"]["per_line"]["revenue"] = json!(0.0);
        snap["score"]["actual_signs"]["revenue"] = json!(1);
        snap["predicted"]["revenue"] = json!(100.0);
        cases.push(("service", snap));
    }
    let path = manifest(temp.path(), &cases);
    assert_eq!(evaluated(&path, CASH, &[]), report(2, Some(0.), true, 0));

    // A corrupt record fails schema validation even if it would rank last.
    let first = temp.path().join("0");
    let mut corrupt = cash_snapshot(100., 150.);
    corrupt["score"]["fitness"] = json!(99.0);
    corrupt["score"]["weights"]["ending_cash"] = json!("broken");
    write(
        &first,
        ".fpa/forecasts/z.snapshot.yaml",
        corrupt.to_string(),
    );
    refused(
        &[
            "portfolio-validate",
            path.to_str().unwrap(),
            "service",
            CASH,
        ],
        "z.snapshot.yaml",
    );
}

#[test]
fn refused_folds_fail_even_at_infinite_tolerance_and_the_remaining_folds_are_scored() {
    let temp = tempfile::tempdir().unwrap();
    let mut bad_model = cash_snapshot(100., 150.);
    bad_model["assumptions"]["channels"] = json!([]);
    let mut absent_line = cash_snapshot(100., 150.);
    absent_line["score"]["weights"]["unknown"] = json!(0.0);
    absent_line["score"]["per_line"]["unknown"] = json!(0.0);
    absent_line["score"]["actual_signs"]["unknown"] = json!(1);
    absent_line["predicted"]["unknown"] = json!(10.0);
    let path = manifest(
        temp.path(),
        &[
            ("service", bad_model),
            ("service", cash_snapshot(100., 150.)),
            ("service", absent_line),
            ("service", cash_snapshot(100., 150.)),
        ],
    );
    assert_eq!(
        evaluated(&path, CASH, &["--tolerance", "inf"]),
        report(4, None, false, 2),
    );
}

#[test]
fn uses_the_first_applied_override_for_wildcards_and_list_indexes() {
    let temp = tempfile::tempdir().unwrap();
    let path = manifest(
        temp.path(),
        &[
            ("service", cash_snapshot(0., 50.)),
            ("service", cash_snapshot(0., 50.)),
        ],
    );
    let root = temp.path();
    for driver in ["channels[*].cogs_pct", "channels[٠].cogs_pct"] {
        assert_eq!(evaluated(&path, driver, &[]), report(0, Some(0.), false, 0));
        correction(&root.join("0"), "a", "open", driver, 0.75);
        correction(&root.join("0"), "b", "applied", driver, 0.25);
        correction(&root.join("0"), "c", "applied", driver, 0.75);
        assert_eq!(evaluated(&path, driver, &[]), report(1, Some(0.), false, 0));
        correction(&root.join("1"), "b", "applied", driver, 0.5);
        assert_eq!(
            evaluated(&path, driver, &[]),
            report(2, Some(0.25), false, 0)
        );
    }
    for (driver, error) in [
        ("channels[8].cogs_pct", "cannot apply override path"),
        ("channels[x].cogs_pct", "malformed override path segment"),
        ("channels[].cogs_pct", "malformed override path segment"),
        ("opex[*].monthly_amount", "cannot apply override path"),
        ("opening_balances[*].cash", "cannot apply override path"),
        ("channels[", "malformed override path segment"),
        (".channels", "malformed override path segment"),
        ("channels[0].missing", "cannot apply override path"),
    ] {
        for name in ["0", "1"] {
            correction(&root.join(name), "b", "applied", driver, 0.25);
        }
        refused(
            &[
                "portfolio-validate",
                path.to_str().unwrap(),
                "service",
                driver,
            ],
            error,
        );
    }
}

#[test]
fn accepts_integral_peers_for_a_forecast_horizon() {
    let temp = tempfile::tempdir().unwrap();
    let mut longer = cash_snapshot(50., 200.);
    longer["assumptions"]["horizon_months"] = json!(3);
    let path = manifest(
        temp.path(),
        &[("service", cash_snapshot(50., 100.)), ("service", longer)],
    );
    assert_eq!(
        evaluated(&path, "horizon_months", &[]),
        report(2, Some(0.75), false, 0)
    );
}

#[test]
fn reports_overflow_in_peer_medians_and_mean_deltas() {
    let temp = tempfile::tempdir().unwrap();
    let large = |cash| {
        let mut snap = cash_snapshot(cash, cash);
        snap["assumptions"]["channels"][0]["annual_revenue"] = json!(0.0);
        snap
    };
    let path = manifest(
        temp.path(),
        &[
            ("service", large(1e308)),
            ("service", large(1e308)),
            ("service", large(1e308)),
        ],
    );
    let args = [
        "portfolio-validate",
        path.to_str().unwrap(),
        "service",
        CASH,
    ];
    refused(&args, "validation peer median must be finite");
    manifest(
        temp.path(),
        &[
            ("service", large(1.0)),
            ("service", large(1.0)),
            ("service", large(1e308)),
            ("service", large(1e308)),
        ],
    );
    refused(&args, "validation mean delta must be finite");
}
