use au_fpa_pack::weekly_actuals_score;
use serde_json::{Value, json};

const EXAMPLE: &str = include_str!("score.yaml");

#[test]
fn carry_integer_closes_until_a_float_enters_the_calculation() {
    let input = r"
forecast: {window_start: 2026-01-01, weeks: 2, opening_cash: 2}
score_lines: [ending_cash]
actuals_by_week:
  2026-01-01: {receipts: 0, disbursements: 0, ending_cash: 2}
  2026-01-08: {receipts: 9007199254740991, disbursements: 9007199254740991, ending_cash: 2}
";
    assert_eq!(weekly_actuals_score(input).unwrap().overall.fitness, 0.0);
    let wrong = input.replace("0991, ending_cash: 2", "0991, ending_cash: 1");
    assert!(
        weekly_actuals_score(&wrong)
            .unwrap_err()
            .contains("does not reconcile")
    );
    // A floating prior close changes the addition, even with whole receipts.
    let mixed = wrong.replacen("ending_cash: 2", "ending_cash: 2.0", 1);
    assert_eq!(weekly_actuals_score(&mixed).unwrap().overall.fitness, 1.0);
    let large = input.replace("9007199254740991", "18446744073709551615");
    assert_eq!(weekly_actuals_score(&large).unwrap().overall.fitness, 0.0);
}

#[test]
fn divide_integer_weights_once_including_ties_to_even() {
    for (a, b, expected) in [
        (9007199254740991_u64, 2, 0.9999999999999998),
        (9007199254740993, 9007199254740991, 0.5),
        (9007199254740995, 9007199254740989, 0.5000000000000002),
        (u64::MAX, u64::MAX, 0.5),
    ] {
        let input = format!("{EXAMPLE}\nweights: {{receipts: {a}, disbursements: {b}}}");
        let score = weekly_actuals_score(&input).unwrap();
        assert_eq!(score.overall.weights["receipts"], expected);
    }
}

#[test]
fn keep_input_order_after_an_oversized_integer_weight() {
    let input = r"
forecast: {window_start: 2026-01-01, opening_cash: 2}
actuals_by_week:
  2026-01-01: {receipts: 3, disbursements: 2, ending_cash: 3, net_cash: 1}
score_lines: [receipts, ending_cash, net_cash, disbursements]
weights: {receipts: 9223372036854775808, ending_cash: 1024.0, net_cash: 1024.0, disbursements: 1024.0}
";
    let score = weekly_actuals_score(input).unwrap();
    assert_eq!(score.overall.weights["receipts"], 1.0);
}

#[test]
fn score_the_last_balance_and_total_flows() {
    let result = weekly_actuals_score(EXAMPLE).unwrap();
    let first = &result.per_week[&1];
    assert_eq!(first.per_line["ending_cash"], 0.1);
    assert_eq!(first.per_line["receipts"], 1. / 3.);
    assert_eq!(first.per_line["disbursements"], 0.);
    assert!((first.fitness - 0.15555555555555556).abs() < 1e-15);
    assert_eq!(result.overall.per_line["ending_cash"], -0.04);
    assert_eq!(result.overall.per_line["receipts"], 0.);
    assert_eq!(result.overall.actual_signs["disbursements"], 1);
    let output = super::run(&["weekly-actuals-score", "rust/score.yaml"]);
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!(result)
    );
}

#[test]
fn signed_errors_and_optional_lines_require_observations() {
    let input = "
forecast: {window_start: 9999-12-31, opening_cash: -10, facility_limit: 8}
actuals_by_week:
  9999-12-31: {receipts: 0, disbursements: 5, ending_cash: -15, net_cash: -5, headroom: -7}
score_lines: [ending_cash, net_cash, headroom, receipts]
weights: {net_cash: 1, headroom: 1, receipts: 0}
";
    let scored = weekly_actuals_score(input).unwrap();
    let total = &scored.overall;
    assert_eq!(total.per_line.len(), 2);
    assert_eq!(total.per_line["net_cash"], 1.);
    assert_eq!(total.per_line["headroom"], 5. / 7.);
    assert_eq!(total.actual_signs["headroom"], -1);
    assert_eq!(total.weights["net_cash"], 0.5);
    for field in [", facility_limit: 8", ", net_cash: -5", ", headroom: -7"] {
        assert!(weekly_actuals_score(&input.replace(field, "")).is_err());
    }
}

#[test]
fn reject_invalid_weights_observations_and_combined_zero() {
    for extra in [
        "score_lines: []",
        "score_lines: [unknown]",
        "score_lines: [revenue, ebitda, gross_margin]",
        "weights: {1: 1}",
        "weights: {receipts: false}",
        "weights: {receipts: -1}",
        "weights: {receipts: .inf}",
        "weights: {receipts: 0}",
        "weights: {net_cash: 1}",
        "weights: {ending_cash: 1e308, receipts: 1e308}",
        "weights: {ending_cash: 1e308, receipts: 1e-100}",
    ] {
        assert!(
            weekly_actuals_score(&format!("{EXAMPLE}\n{extra}")).is_err(),
            "{extra}"
        );
    }
    let input = "
forecast: {window_start: 2026-01-01, opening_cash: 15}
actuals_by_week:
  2026-01-01: {receipts: 1, disbursements: 1, ending_cash: 15}
  2026-01-08: {receipts: -1, disbursements: 1, ending_cash: 13}
";
    assert!(
        weekly_actuals_score(input)
            .unwrap_err()
            .contains("combined period")
    );
    let tiny = input
        .replace(
            "receipts: 1, disbursements: 1, ending_cash: 15",
            "receipts: 1e-310, disbursements: 0, ending_cash: 15",
        )
        .replace(
            "opening_cash: 15",
            "opening_cash: 15, receipts: [{name: A, amount: 100, start_week: 1}]",
        );
    assert!(
        weekly_actuals_score(&tiny)
            .unwrap_err()
            .contains("non-finite scoring")
    );
    let bad = super::run(&["weekly-actuals-score", "rust/roll.yaml"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
}

#[test]
fn refuse_overflow_when_finite_weighted_terms_are_added() {
    let max = f64::MAX;
    let input = json!({
        "forecast":{"opening_cash":0,"window_start":"2026-01-01",
            "receipts":[{"name":"Sale","amount":max,"start_week":1}],
            "disbursements":[{"name":"Cost","amount":max/2.,"start_week":1}]},
        "actuals_by_week":{"2026-01-01":{"receipts":1,"disbursements":0.5,"ending_cash":0.5}},
        "weights":{"disbursements":1,"ending_cash":2,"receipts":2}
    });
    assert!(
        weekly_actuals_score(&input.to_string())
            .unwrap_err()
            .contains("overall score")
    );
}

#[test]
fn combined_flow_rounding_matches_the_two_python_reductions() {
    let mut labels = json!({});
    let mut flows = Vec::new();
    let mut balance = 1000.;
    for i in 0..19 {
        let start = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap() + chrono::Days::new(i * 7);
        let amount = if i == 0 { 1e16 } else { 1. };
        balance += amount;
        labels[start.to_string()] =
            json!({"receipts":amount,"disbursements":0,"ending_cash":balance});
        flows.push(json!({"name":"Sales","amount":amount,"start_week":i+1}));
    }
    let input = json!({"forecast":{"opening_cash":1000,"window_start":"2026-01-01","weeks":19,"receipts":flows},
        "actuals_by_week":labels,"score_lines":["receipts","receipts"]});
    let score = weekly_actuals_score(&input.to_string()).unwrap();
    assert_eq!(score.overall.weights.len(), 1);
    assert_eq!(score.overall.per_line["receipts"], -2. / (1e16 + 18.));
}
