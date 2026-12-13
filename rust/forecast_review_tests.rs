use super::*;
use serde_json::{Value, json};

const SAMPLE: &str = include_str!("forecast-review.json");

fn sample() -> Value {
    serde_json::from_str(SAMPLE).unwrap()
}

#[test]
fn checks_optional_columns_interleaved_with_unrelated_data() {
    let mut input = sample();
    input["bad_debts"] = true.into();
    input["income_tax"] = true.into();
    let frame = &mut input["forecast"];
    let columns = frame["columns"].as_array_mut().unwrap();
    columns.insert(0, "tax_paid".into());
    columns.insert(4, "comment".into());
    columns.push("bad_debts".into());
    let row = frame["rows"][0].as_array_mut().unwrap();
    row.insert(0, 10.into());
    row.insert(4, "reviewed".into());
    row.push(3.into());
    let report = review_forecast(&input.to_string()).unwrap();
    assert!(report.failed);
    assert_eq!(report.findings.len(), 1);
    let finding = &report.findings[0];
    assert_eq!(finding.code, "FR-IDENTITY-EBITDA");
    assert_eq!(finding.expected, Some(47.0));
    assert_eq!(finding.observed, Some(50.0));
}

#[test]
fn reports_invalid_cells_in_column_name_order_and_keeps_independent_checks() {
    let mut input = sample();
    let row = &mut input["forecast"]["rows"][0];
    row[0] = Value::Null;
    row[1] = false.into();
    row[16] = (-1234).into();
    let report = review_forecast(&input.to_string()).unwrap();
    assert!(report.failed);
    let findings = serde_json::to_value(report.findings).unwrap();
    assert_eq!(findings.as_array().unwrap().len(), 4);
    assert_eq!(
        findings[0]["message"],
        "cogs is not a finite number in 2026-01"
    );
    assert_eq!(
        findings[1]["message"],
        "revenue is not a finite number in 2026-01"
    );
    assert_eq!(findings[2]["status"], "NOT_RUN");
    assert!(findings[2]["observed"].is_null());
    assert!(
        findings[2]["message"]
            .as_str()
            .unwrap()
            .ends_with("revenue, cogs")
    );
    assert_eq!(findings[3]["code"], "FR-CASH-ROLLFORWARD");
    assert_eq!(findings[3]["expected"], 122.0);
    assert!(
        findings[3]["message"]
            .as_str()
            .unwrap()
            .contains("-1,234.00")
    );
}

#[test]
fn invalid_months_stop_the_cash_check() {
    for (monthly, horizon, months, problem) in [
        (
            false,
            1,
            vec!["2026-01"],
            "the index is not a monthly PeriodIndex",
        ),
        (
            true,
            1,
            vec!["2026-02", "2026-02"],
            concat!(
                "duplicate month 2026-02; missing month 2026-01; ",
                "the forecast starts at 2026-02, not the configured start 2026-01; ",
                "the forecast has 2 months, not the configured length 1"
            ),
        ),
        (
            true,
            3,
            vec!["2026-01", "2026-03", "2026-02"],
            "the months are not in calendar order",
        ),
    ] {
        let mut input = sample();
        input["horizon_months"] = horizon.into();
        let frame = &mut input["forecast"];
        frame["monthly_index"] = monthly.into();
        frame["rows"] = vec![frame["rows"][0].clone(); months.len()].into();
        frame["index"] = json!(months);
        let report = review_forecast(&input.to_string()).unwrap();
        assert!(report.failed);
        assert_eq!(report.findings.len(), 2);
        assert_eq!(report.findings[0].message, problem);
        assert_eq!(report.findings[1].code, "FR-CASH-ROLLFORWARD");
        assert_eq!(report.findings[1].status, ForecastReviewStatus::NotRun);
    }
}

#[test]
fn refuses_invalid_shapes_and_unrepresentable_months_before_review() {
    let mut input = sample();
    input["horizon_months"] = 121.into();
    assert!(
        review_forecast(&input.to_string())
            .unwrap_err()
            .contains("between 1 and 120")
    );
    input["horizon_months"] = 2.into();
    input["start_month"] = "9999-12".into();
    assert!(
        review_forecast(&input.to_string())
            .unwrap_err()
            .contains("outside the supported range")
    );
    input["start_month"] = "2026-01".into();
    input["forecast"]["rows"] = json!([[]]);
    assert!(
        review_forecast(&input.to_string())
            .unwrap_err()
            .contains("index and columns")
    );
}

#[test]
fn arithmetic_overflow_and_missing_cash_leave_controls_unavailable() {
    let mut input = sample();
    input["opening_cash"] = json!(1e308);
    let row = &mut input["forecast"]["rows"][0];
    row[0] = json!(1e308);
    row[1] = json!(-1e308);
    row[15] = json!(1e308);
    let report = review_forecast(&input.to_string()).unwrap();
    let unavailable: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.status == ForecastReviewStatus::NotRun)
        .map(|f| f.code.as_str())
        .collect();
    assert_eq!(
        unavailable,
        ["FR-IDENTITY-GROSS-PROFIT", "FR-CASH-ROLLFORWARD"]
    );

    input["forecast"]["rows"][0][16] = Value::Null;
    let report = review_forecast(&input.to_string()).unwrap();
    let cash = report.findings.last().unwrap();
    assert_eq!(cash.code, "FR-CASH-ROLLFORWARD");
    assert_eq!(cash.status, ForecastReviewStatus::NotRun);
    assert!(cash.message.ends_with("is not a finite number"));
}

#[test]
fn checks_a_clean_frame_and_reports_missing_tax_cash() {
    let clean = review_forecast(SAMPLE).unwrap();
    assert!(!clean.failed && clean.findings.is_empty());

    let with_provision = SAMPLE.replacen('{', r#"{"income_tax":true,"#, 1);
    let report = review_forecast(&with_provision).unwrap();
    assert!(report.failed);
    assert_eq!(report.findings.len(), 2);
    assert_eq!(report.findings[0].code, "FR-MISSING-COLUMN");
    assert!(report.findings[0].message.contains("tax_paid"));
    assert_eq!(report.findings[1].code, "FR-IDENTITY-OPERATING-CASH-FLOW");
    assert_eq!(report.findings[1].status, ForecastReviewStatus::NotRun);
}

#[test]
fn preserves_integer_arithmetic_until_the_binary64_comparison() {
    let revenue = "100000000000000000000000000000000000001";
    let goods = "100000000000000000000000000000000000000";
    let frame = SAMPLE.replace("100.0, 40.0, 60.0", &format!("{revenue}, {goods}, 60.0"));
    let report = review_forecast(&frame).unwrap();
    assert!(report.failed);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].code, "FR-IDENTITY-GROSS-PROFIT");
    assert_eq!(report.findings[0].expected, Some(1.0));
}

#[test]
fn duplicate_ending_cash_cannot_pass_the_cash_control() {
    let duplicate = SAMPLE
        .replace(r#""ending_cash""#, r#""ending_cash","ending_cash""#)
        .replace("122.0]]", "122.0,122.0]]");
    let report = review_forecast(&duplicate).unwrap();
    assert!(report.failed);
    assert_eq!(report.findings.len(), 2);
    assert_eq!(report.findings[0].code, "FR-DUPLICATE-COLUMN");
    assert_eq!(report.findings[1].code, "FR-CASH-ROLLFORWARD");
    assert_eq!(report.findings[1].status, ForecastReviewStatus::NotRun);
}
#[test]
fn rolls_exact_integer_balances_before_converting_to_binary64() {
    let mut sample = sample();
    sample["horizon_months"] = 2.into();
    sample["opening_cash"] = 9_007_199_254_740_993_u64.into();
    sample["forecast"]["index"] = json!(["2026-01", "2026-02"]);
    let row = sample["forecast"]["rows"][0].clone();
    let mut first = row.clone();
    first[15] = (-9_007_199_254_740_992_i64).into();
    first[16] = 9_007_199_254_740_993_u64.into();
    let mut second = row;
    second[15] = (-9_007_199_254_740_992_i64).into();
    second[16] = 0.into();
    sample["forecast"]["rows"] = json!([first, second]);
    let report = review_forecast(&sample.to_string()).unwrap();
    let cash: Vec<_> = report
        .findings
        .iter()
        .filter(|finding| finding.code == "FR-CASH-ROLLFORWARD")
        .collect();
    assert_eq!(cash.len(), 2);
    assert!(cash.iter().all(|finding| finding.expected == Some(1.0)));
}
