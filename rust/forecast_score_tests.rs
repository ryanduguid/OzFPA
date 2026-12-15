use std::process::Command;

use au_fpa_pack::{
    MonthlyTable, aggregate_periods, extract_lines, monthly_actuals_score, score_forecast,
    score_forecast_from_config,
};
use indexmap::IndexMap;
use serde_json::to_value;

#[test]
fn score_reduced_tables_without_a_workspace() {
    let source = include_str!("monthly.yaml");
    let tables: IndexMap<String, MonthlyTable> = yaml_serde::from_str(source).unwrap();
    let lines = ["gross_margin", "ending_cash", "ebitda", "revenue"];
    let predicted = extract_lines(&tables["forecast_by_month"], &lines).unwrap();
    let actual = aggregate_periods(&tables["actuals_by_month"], &lines).unwrap();
    assert!(predicted.keys().eq(lines));
    assert!(actual.keys().eq(lines));
    assert_eq!(predicted["gross_margin"], 120.0 / 300.0);
    assert_eq!(actual["gross_margin"], 80.0 / 240.0);
    assert_eq!(actual["ending_cash"], 100.0);
    assert_eq!(actual["ebitda"], -10.0);
    let result = score_forecast(&predicted, &actual, None).unwrap();
    assert_eq!(result.per_line["ebitda"], 3.0);
    assert_eq!(result.actual_signs["ebitda"], -1);
    assert_eq!(
        to_value(result).unwrap(),
        to_value(monthly_actuals_score(source).unwrap()).unwrap()
    );
}

#[test]
fn aggregate_only_the_selected_evidence_in_month_order() {
    let table: MonthlyTable = yaml_serde::from_str(
        "2026-08: {revenue: -1, gross_profit: 1, ending_cash: -7, units: -1.0e+18}
2026-05: {revenue: 1, gross_profit: 0, units: 1.0e+18}
2026-06: {revenue: 0, gross_profit: 2, units: 1.0}",
    )
    .unwrap();
    let lines = ["ending_cash", "units", "gross_margin", "units"];
    let predicted = extract_lines(&table, &lines).unwrap();
    let actual = aggregate_periods(&table, &lines).unwrap();
    assert_eq!(predicted.len(), 3);
    assert_eq!(predicted["units"], 0.0);
    assert_eq!(actual["units"], 1.0);
    for totals in [predicted, actual] {
        assert_eq!(totals["ending_cash"], -7.0);
        assert_eq!(totals["gross_margin"], 0.0);
    }
}

#[test]
fn reject_missing_evidence_bad_dates_and_unrepresentable_margins() {
    for source in [
        "{}",
        "2026-13: {revenue: 1, gross_profit: 1}",
        "2026-01: {revenue: 0}",
        "2026-01: {revenue: 1, gross_profit: .inf}",
        "2026-01: {revenue: 1.0e-300, gross_profit: 1.0e+300}",
    ] {
        let table = yaml_serde::from_str(source).unwrap();
        assert!(
            extract_lines(&table, &["gross_margin"]).is_err(),
            "{source}"
        );
        assert!(
            aggregate_periods(&table, &["gross_margin"]).is_err(),
            "{source}"
        );
    }
}

#[test]
fn custom_weights_disable_unused_lines_and_keep_the_sign_of_a_loss() {
    let predicted = IndexMap::from([("loss".into(), -3.0), ("other".into(), f64::NAN)]);
    let actual = IndexMap::from([("loss".into(), -4.0)]);
    let weights = IndexMap::from([("other".into(), 0.0), ("loss".into(), 2.0)]);
    let result = score_forecast(&predicted, &actual, Some(&weights)).unwrap();
    assert_eq!(result.fitness, 0.25);
    assert_eq!(result.per_line["loss"], 0.25);
    assert_eq!(result.weights.len(), 1);
    assert_eq!(result.weights["loss"], 1.0);
    assert_eq!(result.actual_signs["loss"], -1);
    for invalid in [f64::INFINITY, f64::NAN, -1.0, 0.0] {
        let bad = IndexMap::from([("loss".into(), invalid)]);
        assert!(score_forecast(&predicted, &actual, Some(&bad)).is_err());
    }
    assert!(score_forecast(&predicted, &actual, None).is_err());
    assert!(score_forecast(&predicted, &IndexMap::new(), Some(&weights)).is_err());
    assert!(score_forecast(&actual, &actual, Some(&IndexMap::new())).is_err());
}

#[test]
fn a_positive_weight_cannot_silently_disable_a_metric() {
    let evidence = IndexMap::from([("large".into(), 1.0), ("tiny".into(), 2.0)]);
    let weights = IndexMap::from([("large".into(), 1e308), ("tiny".into(), 1e-300)]);
    let source = "predicted: {large: 1, tiny: 2}
actual: {large: 1, tiny: 2}
weights: {large: 1.0e+308, tiny: 1.0e-300}";
    for error in [
        score_forecast(&evidence, &evidence, Some(&weights)).unwrap_err(),
        score_forecast_from_config(source).unwrap_err(),
    ] {
        assert_eq!(error, "a positive weight rounded to zero");
    }
    let monthly = format!(
        "{}\nscore_lines: [large]\nweights: {{large: 1.0e+308, tiny: 1.0e-300}}",
        include_str!("monthly.yaml")
    );
    assert_eq!(
        monthly_actuals_score(&monthly).unwrap_err(),
        "weighted line tiny missing from score_lines"
    );
}

#[test]
fn command_rejects_partial_or_ambiguous_scores() {
    let good = "predicted: {units: -6, ignored: null}
actual: {units: -4}
weights: {units: 3, ignored: 0}";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("score.yaml");
    let run = |source: &str| {
        std::fs::write(&path, source).unwrap();
        Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
            .arg("score-forecast")
            .arg(&path)
            .output()
            .unwrap()
    };
    let result = run(good);
    assert!(result.status.success(), "{:?}", result.stderr);
    assert!(result.stderr.is_empty());
    let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["per_line"]["units"], -0.5);
    assert_eq!(value["fitness"], 0.5);
    for bad in [
        good.replace("-4", "0"),
        good.replace("-4", "null"),
        good.replace("-6", "'6'"),
        good.replace("-6", ".nan"),
        good.replace("-6", "-6, units: 8"),
        good.replace("3,", "false,"),
        good.replace("ignored: 0", "extra: 1"),
        good.replace("units: -4", "missing: 4"),
        format!("{good}\nscore_lines: [units]"),
    ] {
        let result = run(&bad);
        assert_eq!(result.status.code(), Some(2), "{bad}");
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
    let defaults = "predicted: &p {revenue: 3, ebitda: -2, ending_cash: 4, gross_margin: 1}
actual: *p";
    assert_eq!(score_forecast_from_config(defaults).unwrap().fitness, 0.0);
}
