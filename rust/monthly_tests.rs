use au_fpa_pack::{MonthlyTable, holdout_backtest, monthly_actuals_score};
use std::process::Command;

const EXAMPLE: &str = include_str!("monthly.yaml");

#[test]
fn score_flows_final_cash_and_the_ratio_of_totals() {
    let score = monthly_actuals_score(EXAMPLE).unwrap();
    assert_eq!(score.weights["ending_cash"], 0.4);
    assert_eq!(score.weights["ebitda"], 0.3);
    assert_eq!(score.weights["revenue"], 0.2);
    assert_eq!(score.weights["gross_margin"], 0.1);
    assert_eq!(score.actual_signs["ebitda"], -1);
    assert_eq!(score.per_line["ebitda"], 3.0);
    assert_eq!(score.per_line["ending_cash"], -0.1);
    assert_eq!(score.per_line["revenue"], 0.25);
    assert!((score.per_line["gross_margin"] - 0.2).abs() < 1e-15);
    assert!((score.fitness - 1.01).abs() < 1e-15);
}

#[test]
fn disabled_lines_need_no_evidence_and_zero_forecast_revenue_has_zero_margin() {
    let text = EXAMPLE.replace("revenue: 200", "revenue: -100");
    let score = monthly_actuals_score(&format!(
        "{text}\nscore_lines: [gross_margin, missing, gross_profit]\nweights: {{gross_margin: 1, missing: 0, gross_profit: 1}}"
    )).unwrap();
    assert_eq!(score.per_line.len(), 2);
    assert_eq!(score.per_line["gross_margin"], -1.0);
    assert_eq!(score.per_line["gross_profit"], 0.5);
}

#[test]
fn keep_integer_cancellation_and_sum_long_float_columns() {
    let text = "score_lines: [bars]
forecast_by_month:
  2025-12: {bars: 9007199254740993}
  2026-01: {bars: -9007199254740992}
actuals_by_month:
  2026-01: {bars: 2}
  2025-12: {bars: 0}";
    assert_eq!(monthly_actuals_score(text).unwrap().fitness, 0.5);
    let mut months = String::new();
    for i in 0..129 {
        months.push_str(&format!(
            "  {}-{:02}: {{bars: 0.5}}\n",
            2000 + i / 12,
            i % 12 + 1
        ));
    }
    let text =
        format!("score_lines: [bars]\nforecast_by_month:\n{months}actuals_by_month:\n{months}");
    assert_eq!(monthly_actuals_score(&text).unwrap().fitness, 0.0);
}

#[test]
fn reject_wrong_windows_missing_evidence_and_invalid_totals() {
    for (text, expected) in [
        ("actuals_by_month: {}".into(), "missing forecast"),
        (
            "actuals_by_month: {}\nforecast_by_month: {}".into(),
            "nonempty",
        ),
        (EXAMPLE.replace("2026-07", "2026-09"), "missing month"),
        (
            EXAMPLE.replacen("2026-07", "2026-08", 1),
            "forecast months must match",
        ),
        (EXAMPLE.replace("2026-07", "2026-7"), "YYYY-MM"),
        (
            EXAMPLE.replace("revenue: 80", "other: 80"),
            "actual: 2026-06 needs a finite revenue",
        ),
        (
            EXAMPLE.replace("revenue: 80", "revenue: -160"),
            "nonzero actual",
        ),
        (
            EXAMPLE.replace("ending_cash: 90", "ending_cash: null"),
            "forecast: 2026-07 needs a finite ending_cash",
        ),
        (
            EXAMPLE.replace("gross_profit: 40", "gross_profit: 1e308"),
            "non-finite total",
        ),
        (
            EXAMPLE.replace("gross_profit: 50", "gross_profit: .nan"),
            "finite gross_profit",
        ),
        (
            EXAMPLE.replace("ebitda: -20", "ebitda: '1'"),
            "finite ebitda",
        ),
        (
            EXAMPLE.replace("gross_profit: 40", "gross_profit: 0"),
            "nonzero actual",
        ),
    ] {
        assert!(
            monthly_actuals_score(&text).unwrap_err().contains(expected),
            "{text}"
        );
    }
}

const HISTORY: &str = "score_lines: [revenue]
actuals_by_month:
  2026-02: {revenue: 30}
  2025-10: {revenue: 10}
  2026-01: {revenue: 20}
  2025-12: {revenue: 12}";

#[test]
fn fit_only_on_earlier_months_even_with_training_gaps_and_unsorted_input() {
    let result = holdout_backtest(HISTORY, 2, |fit| {
        assert_eq!(
            fit.keys().map(String::as_str).collect::<Vec<_>>(),
            ["2025-10", "2025-12"]
        );
        let recent = &fit["2025-12"];
        Ok(MonthlyTable::from([
            ("2026-02".into(), recent.clone()),
            ("2026-01".into(), recent.clone()),
        ]))
    })
    .unwrap();
    assert_eq!(result.per_line["revenue"], -26.0 / 50.0);
}

#[test]
fn refuse_bad_splits_before_fitting_and_propagate_fit_errors() {
    for (text, count) in [
        (HISTORY.into(), 0),
        (HISTORY.into(), 4),
        (HISTORY.into(), usize::MAX),
        (HISTORY.replace("2026-01", "2026-04"), 2),
        (HISTORY.replace("2025-10", "2025Q4"), 2),
        (HISTORY.replace("2025-10", "2025-12"), 2),
        (HISTORY.replace("revenue: 30", "other: 30"), 2),
        (HISTORY.replace("revenue: 30", "revenue: -20"), 2),
        (format!("{HISTORY}\nweights: {{revenue: 0}}"), 2),
        (EXAMPLE.into(), 1),
    ] {
        assert!(holdout_backtest(&text, count, |_| panic!("invalid split reached fit")).is_err());
    }
    let wrong = holdout_backtest(HISTORY, 2, |fit| Ok(fit.clone())).unwrap_err();
    assert!(wrong.contains("forecast months must match"));
    assert_eq!(
        holdout_backtest(HISTORY, 2, |_| Err("fit failed".into())).unwrap_err(),
        "fit failed"
    );
}

#[test]
fn command_scores_the_example_and_writes_nothing_on_failure() {
    let run = |path| {
        Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
            .args(["monthly-actuals-score", path])
            .output()
            .unwrap()
    };
    let output = run("rust/monthly.yaml");
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        serde_json::to_value(monthly_actuals_score(EXAMPLE).unwrap()).unwrap()
    );
    let bad = run("rust/score.yaml");
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
}
