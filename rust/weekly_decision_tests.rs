use super::{BASE, CASES, run};
use au_fpa_pack::{cash13_decisions, cash13_from_config, load_cash13_config, opening_buffer};
use serde_json::{Value, json};
use std::fs;

#[test]
fn cash_labels_keep_the_sign_and_group_whole_digits() {
    use au_fpa_pack::format_cash;
    assert_eq!(format_cash(-1234567.25), "-1,234,567.25");
    assert_eq!(format_cash(0.0), "0.00");
    assert_eq!(format_cash(f64::NEG_INFINITY), "-inf");
}

#[test]
fn decisions_expose_changed_amounts_and_deferred_receipts_only() {
    let cfg = load_cash13_config(BASE).unwrap();
    let scenarios = CASES.replace("delay_weeks: 2", "delay_weeks: 2, amount_factor: 0.75");
    let rows = cash13_decisions(&cfg, &scenarios).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["changed_assumptions"], json!({}));
    assert_eq!(rows[0]["ending_cash_change"], 0.0);
    assert_eq!(rows[0]["one_off_receipts_beyond_horizon"], json!([]));
    assert_eq!(
        rows[1]["changed_assumptions"]["receipts"][0],
        json!({"name":"Sales","delay_weeks":2,"amount_factor":0.75})
    );
    assert_eq!(
        rows[1]["one_off_receipts_beyond_horizon"],
        json!([{"name":"Sales","week":4,"amount":450.0}])
    );
    assert_eq!(rows[1]["ending_cash_change"], -600.0);
    assert_eq!(rows[1]["negative_weeks"], json!([3]));
    assert_eq!(rows[1]["first_negative_week"], 3);
    assert_eq!(rows[1]["first_headroom_breach_week"], 3);
    assert!(cash13_decisions(&cfg, "scenarios: [{name: BASE}]").is_err());
    assert!(cash13_decisions(&cfg, "scenarios: [{name: A}, {name: a}]").is_err());
    let large = load_cash13_config("opening_cash: 1.0e308").unwrap();
    assert!(cash13_decisions(&large, "scenarios: [{name: Down, opening_cash: -1.0e308}]").is_err());
}

#[test]
fn minimum_uses_first_week_excludes_opening_and_keeps_zero_non_negative() {
    let cfg = load_cash13_config(
        "opening_cash: -5\nweeks: 3\nreceipts: [{name: A, amount: 5, start_week: 1}]",
    )
    .unwrap();
    let rows = cash13_decisions(&cfg, "scenarios: [{name: Same}]").unwrap();
    for row in rows {
        assert_eq!(row["min_cash"], 0.0);
        assert_eq!(row["min_week"], 1);
        assert!(row["first_negative_week"].is_null());
        assert_eq!(row["negative_weeks"], json!([]));
    }
    assert_eq!(
        opening_buffer(&cfg, 0.0).unwrap()["additional_opening_buffer"],
        0.0
    );
}

#[test]
fn floor_reruns_change_only_the_opening_balance() {
    let mut cfg = load_cash13_config(
        "opening_cash: 10\nweeks: 3\ndisbursements: [{name: Pay, amount: 5, start_week: 2}]",
    )
    .unwrap();
    let before = cash13_from_config(&cfg, None).unwrap();
    for (floor, extra) in [(0., 0.), (5., 0.), (9., 4.), (-5., 0.)] {
        let result = opening_buffer(&cfg, floor).unwrap();
        assert_eq!(result["additional_opening_buffer"], extra);
        assert_eq!(result["meets_floor_without_buffer"], extra == 0.);
        assert_eq!(result["buffered_opening_cash"], 10. + extra);
        assert_eq!(result["buffered"]["min_cash"], 5. + extra);
        assert_eq!(result["unbuffered"]["min_cash"], 5.);
        cfg.opening_cash += extra;
        let rerun = cash13_from_config(&cfg, None).unwrap();
        cfg.opening_cash -= extra;
        for (a, b) in before.weekly.iter().zip(rerun.weekly) {
            assert_eq!(b.ending_cash - a.ending_cash, extra);
            assert_eq!(
                (a.receipts, a.disbursements, a.net_cash),
                (b.receipts, b.disbursements, b.net_cash)
            );
        }
    }
    let large = load_cash13_config("opening_cash: -1.0e308").unwrap();
    assert!(opening_buffer(&large, 1.0e308).is_err());
}

#[test]
fn weekly_commands_match_the_library_and_refuse_invalid_floors() {
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("cash13.yaml");
    let scenarios = dir.path().join("scenarios.yaml");
    fs::write(&model, BASE).unwrap();
    fs::write(&scenarios, CASES).unwrap();
    let file = model.to_str().unwrap();
    let cases = scenarios.to_str().unwrap();
    let cfg = load_cash13_config(BASE).unwrap();
    for (args, expected) in [
        (
            ["cash13-decisions", file, "--scenarios", cases],
            json!(cash13_decisions(&cfg, CASES).unwrap()),
        ),
        (
            ["opening-buffer", file, "--floor", "-0.25"],
            opening_buffer(&cfg, -0.25).unwrap(),
        ),
    ] {
        let result = run(&args);
        assert!(result.status.success(), "{:?}", result.stderr);
        assert_eq!(
            serde_json::from_slice::<Value>(&result.stdout).unwrap(),
            expected
        );
    }
    fs::write(&scenarios, "scenarios: [{name: base}]").unwrap();
    let rejected = run(&["cash13-decisions", file, "--scenarios", cases]);
    assert!(!rejected.status.success());
    assert!(rejected.stdout.is_empty());
    for floor in ["nan", "inf", "-inf", "true", "1,000"] {
        let result = run(&["opening-buffer", file, "--floor", floor]);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
    }
}
