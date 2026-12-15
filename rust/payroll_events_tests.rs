use std::collections::BTreeMap;

use au_fpa_pack::{
    PayrollEvent, PayrollMonth, RolePayment, Withholding, monthly_settlement, settlement_events,
    settlement_events_from_config, settlement_weekly_flows,
};
use chrono::{Days, NaiveDate};
use serde_json::{Value, json};

const EXAMPLE: &str = include_str!("payroll-events.yaml");

fn fixture() -> Value {
    yaml_serde::from_str(EXAMPLE).unwrap()
}

fn day(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

fn refuse(config: &Value, expected: &str) {
    let error = settlement_events_from_config(&config.to_string()).unwrap_err();
    assert!(error.contains(expected), "{error}");
}

#[test]
fn dated_roles_feed_weekly_cash_and_monthly_liabilities() {
    let result = super::run(&["settlement-events", "rust/payroll-events.yaml"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let events: Vec<PayrollEvent> = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(events.len(), 8);
    assert_eq!(events[0].amount, 360.0);
    assert_eq!(events[3].amount, 340.0);
    assert_eq!(events[3].obligation_date, day("2026-07-10"));
    assert_eq!(events[1].due_date, day("2026-08-21"));
    assert_eq!(events[1].cash_date, day("2026-08-19"));
    let monthly = monthly_settlement(
        &json!({
            "start_month": "2026-07", "horizon_months": 2, "payroll": &events
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        monthly["2026-07"]["payg_withholding_closing"].as_f64(),
        Some(100.0)
    );
    assert_eq!(
        monthly["2026-08"]["payg_withholding_cash"].as_f64(),
        Some(100.0)
    );
    assert_eq!(
        monthly["2026-08"]["payg_withholding_closing"].as_f64(),
        Some(0.0)
    );
    let weekly = settlement_weekly_flows(
        &json!({
            "window_start": "2026-07-03", "weeks": 8, "payroll": events
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(weekly[1].start_week, 7);
    assert_eq!(weekly[1].amount, 40.0);
    assert_eq!(weekly.iter().map(|flow| flow.amount).sum::<f64>(), 916.0);
}

#[test]
fn role_totals_must_reconcile_within_half_a_cent_per_payment() {
    let mut input = fixture();
    input["payroll"][0]["gross_wages"] = json!(799.985);
    assert!(settlement_events_from_config(&input.to_string()).is_ok());
    for invalid in [800.0150000000001, 799.9849999999999, -1.0] {
        input["payroll"][0]["gross_wages"] = json!(invalid);
        refuse(&input, "do not reconcile");
    }
    let mut input = fixture();
    input["payroll"][0]["bonuses"] = json!(1.0);
    refuse(&input, "without bonuses");
    let mut input = fixture();
    input["role_withholding"][2]["payday"] = json!("2026-07-03");
    refuse(&input, "repeats a role and payday");
    input["role_withholding"][2]["role_name"] = json!("Drafter");
    refuse(&input, "missing a payday");
    input["role_withholding"][2]["payday"] = json!("2026-07-13");
    refuse(&input, "undeclared payday");
}

#[test]
fn role_amounts_are_exact_non_negative_cents() {
    let mut input = fixture();
    for (amount, expected) in [
        (json!(300.0), "quoted decimals"),
        (json!("300.000"), "at most 2 decimal"),
        (json!("-1"), "finite decimals"),
        (json!("."), "finite decimals"),
        (json!("Ⅲ"), "finite decimals"),
        (json!("1e350"), "exceeds the range"),
        (json!("30.00"), "cannot exceed"),
    ] {
        input["role_withholding"][0]["earnings"] = amount;
        refuse(&input, expected);
    }
    input["role_withholding"][0]["earnings"] = json!("1e30");
    refuse(&input, "cannot be added exactly");
    input["payroll"][0]["gross_wages"] = json!(1e30);
    input["role_withholding"].as_array_mut().unwrap().remove(1);
    input["role_withholding"][1]["earnings"] = json!("0");
    input["role_withholding"][1]["withholding"] = json!("0");
    refuse(&input, "cannot be added exactly");
}

#[test]
fn refuse_inexact_monthly_addition_and_gross_difference() {
    let mut input = fixture();
    let roles = input["role_withholding"].as_array_mut().unwrap();
    roles.remove(1);
    roles[0]["earnings"] = json!("1e30");
    roles[1]["earnings"] = json!("0.01");
    roles[1]["withholding"] = json!("0");
    refuse(&input, "cannot be added exactly");
    input["role_withholding"][1]["earnings"] = json!("0");
    input["payroll"][0]["gross_wages"] = json!(0.01);
    refuse(&input, "cannot be added exactly");
}

#[test]
fn exact_roles_accept_decimal_spellings_and_use_actual_net_wages() {
    let mut input = fixture();
    input["role_withholding"][0]["earnings"] = json!("  _٣_٠_٠.٠٠_  ");
    input["role_withholding"][1]["earnings"] = json!("1_00.00");
    let events = settlement_events_from_config(&input.to_string()).unwrap();
    assert_eq!(events, settlement_events_from_config(EXAMPLE).unwrap());

    input["payroll"][0]["gross_wages"] = json!(0.005);
    input["role_withholding"] = json!([
        {"role_name": "Clerk", "payday": "2026-07-03", "earnings": "0.01", "withholding": "0.01"},
        {"role_name": "Clerk", "payday": "2026-07-10", "earnings": "0", "withholding": "0"},
    ]);
    let events = settlement_events_from_config(&input.to_string()).unwrap();
    assert_eq!(events[0].component, "payg_withholding");
    assert_eq!(events[0].amount, 0.01);
    assert!(events.iter().all(|event| event.component != "net_wages"));
}

#[test]
fn refuse_invalid_costs_before_an_equal_split_can_drop_them() {
    let mut input = fixture();
    input["role_withholding"] = Value::Null;
    input["payg_withholding_rate_assumption"] = json!(0.5);
    let tiny = f64::from_bits(1);
    input["payroll"][0]["super_guarantee"] = json!(-tiny);
    refuse(&input, "must be finite and non-negative");
    input["payroll"][0]["super_guarantee"] = json!(tiny);
    refuse(&input, "too small to split across paydays");
    input["payroll"][0]["gross_wages"] = json!(tiny);
    for rate in [0.25, 0.5, 0.75] {
        input["payg_withholding_rate_assumption"] = json!(rate);
        refuse(&input, "too small to split into net wages and withholding");
    }
    input["payroll"][0]["gross_wages"] = json!(-tiny);
    refuse(
        &input,
        "gross wages and bonuses must be finite and non-negative",
    );
}

#[test]
fn average_wages_and_a_zero_role_register_both_keep_super_payments() {
    let mut input = fixture();
    input["payroll"][0]["gross_wages"] = json!(800);
    input["payg_withholding_rate_assumption"] = json!(0.2);
    input["role_withholding"] = Value::Null;
    let events = settlement_events_from_config(&input.to_string()).unwrap();
    assert_eq!(events[0].amount, 320.0);
    assert_eq!(events[1].amount, 80.0);
    assert_eq!(events[2].amount, 48.0);

    input["payroll"][0]["gross_wages"] = json!(0);
    input["payg_withholding_rate_assumption"] = Value::Null;
    input["role_withholding"] = json!([]);
    let events = settlement_events_from_config(&input.to_string()).unwrap();
    assert_eq!(events[0].component, "super_guarantee");
    assert_eq!(events[0].amount, 48.0);
    assert_eq!(events[1].amount, 48.0);
}

#[test]
fn reject_ambiguous_paydays_and_due_rules() {
    for (from, to, expected) in [
        (
            "source_period: 2026-07",
            "source_period: 2026-13",
            "expected a YYYY-MM month",
        ),
        (
            "2026-07-10, 2026-07-03",
            "2026-7-10, 2026-07-03",
            "expected YYYY-MM-DD",
        ),
        (
            "2026-07-10, 2026-07-03",
            "2026-07-03, 2026-07-03",
            "paydays are repeated",
        ),
        (
            "2026-07-10, 2026-07-03",
            "2026-07-10, 2026-06-03",
            "outside the payroll months",
        ),
        (
            "payg_withholding: 2",
            "payg_withholding: 999999999",
            "cash date is outside",
        ),
        (
            "payg_withholding: 2",
            "net_wages: 1",
            "before the obligation",
        ),
        (
            "payg_withholding: 2",
            "annual_leave: 2",
            "unknown payroll component",
        ),
        (
            "workers_comp, obligation",
            "net_wages, obligation",
            "due_rules cannot move",
        ),
        ("2026-07-17}", "2026-07-02}", "before the obligation"),
        (
            "2026-07-10, due_date: 2026-08-21",
            "2026-07-03, due_date: 2026-08-21",
            "due_dates repeats",
        ),
        (
            "2026-07-10, due_date: 2026-08-21",
            "2026-07-11, due_date: 2026-08-21",
            "missing due date",
        ),
    ] {
        let error = settlement_events_from_config(&EXAMPLE.replace(from, to)).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn require_a_rate_or_roles_and_dates_for_each_payable_cost() {
    let mut input = fixture();
    input["payg_withholding_rate_assumption"] = json!(0.2);
    refuse(&input, "choose either");
    input["role_withholding"] = Value::Null;
    input["payg_withholding_rate_assumption"] = json!(1);
    refuse(&input, "below 1");
    input["payg_withholding_rate_assumption"] = json!(0.2);
    input["paydays"] = json!([]);
    refuse(&input, "costs but no payday");
    input["due_dates"] = json!([]);
    refuse(&input, "no due rule");
}

#[test]
fn library_calls_the_caller_supplied_due_rule_for_month_end() {
    let month = PayrollMonth {
        source_period: "2028-02".into(),
        gross_wages: 0.0,
        bonuses: 0.0,
        super_guarantee: 0.0,
        payroll_tax: 30.0,
        workers_comp: 0.0,
    };
    let mut obligations = Vec::new();
    let mut rules = BTreeMap::from([("payroll_tax".into(), |obligation| {
        obligations.push(obligation);
        Ok(obligation + Days::new(12))
    })]);
    let early = BTreeMap::from([("payroll_tax".into(), 2)]);
    let events = settlement_events(
        std::slice::from_ref(&month),
        &[],
        Withholding::AverageRate(0.0),
        &mut rules,
        &early,
    )
    .unwrap();
    assert_eq!(events[0].due_date, day("2028-03-12"));
    assert_eq!(events[0].cash_date, day("2028-03-10"));

    let due = rules.remove("payroll_tax").unwrap();
    rules.insert("payg_withholding".into(), due);
    let payday = day("2028-02-18");
    let role = RolePayment {
        role_name: "Clerk".into(),
        payday,
        earnings: "100".into(),
        withholding: "20".into(),
    };
    let wages = PayrollMonth {
        gross_wages: 100.0,
        payroll_tax: 0.0,
        ..month
    };
    let events = settlement_events(
        &[wages],
        &[payday],
        Withholding::Roles(&[role]),
        &mut rules,
        &early,
    )
    .unwrap();
    drop(rules);
    assert_eq!(obligations, [day("2028-02-29"), payday]);
    assert_eq!(events[0].amount, 80.0);
    assert_eq!(events[1].due_date, day("2028-03-01"));
}

#[test]
fn library_dates_must_fit_the_iso_calendar() {
    let mut payroll = [PayrollMonth {
        source_period: "9999-12".into(),
        gross_wages: 0.0,
        bonuses: 0.0,
        super_guarantee: 0.0,
        payroll_tax: 1.0,
        workers_comp: 0.0,
    }];
    let outside = NaiveDate::from_ymd_opt(10000, 1, 1).unwrap();
    let mut rules = BTreeMap::from([("payroll_tax".into(), |_| Ok(outside))]);
    let early = BTreeMap::from([("payroll_tax".into(), 1)]);
    let generate = |paydays: &[NaiveDate], rules: &mut BTreeMap<String, _>| {
        settlement_events(
            &payroll,
            paydays,
            Withholding::AverageRate(0.0),
            rules,
            &early,
        )
    };
    assert!(
        generate(&[outside], &mut rules)
            .unwrap_err()
            .contains("paydays must be in years")
    );
    assert!(
        generate(&[], &mut rules)
            .unwrap_err()
            .contains("due date is outside")
    );
    payroll[0].gross_wages = 1.0;
    payroll[0].payroll_tax = 0.0;
    let payday = day("9999-12-31");
    let role = RolePayment {
        role_name: "Clerk".into(),
        payday,
        earnings: "1".into(),
        withholding: "0".into(),
    };
    let events = settlement_events(
        &payroll,
        &[payday],
        Withholding::Roles(&[role]),
        &mut rules,
        &early,
    )
    .unwrap();
    assert_eq!(events[0].cash_date, payday);
}
