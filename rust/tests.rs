use au_fpa_pack::{cash13, risk_week_actions};
use std::process::Command;

mod grant_cash_tests;
mod payroll_due_tests;
mod payroll_events_tests;
mod payroll_forecast_tests;
mod planning_cash_tests;
mod project_cash_tests;
mod quarter_close_tests;
mod revenue_bridge_tests;
mod role_withholding_tests;
mod tax_cashflow_tests;
mod weekly_decision_tests;
mod withholding_fixture;

mod analysis_cli_tests;
mod cash13_workbook_cli_tests;
mod company_cli_tests;
mod connector_tests;
mod dated_tests;
mod depreciation_tests;
mod driver_cli_tests;
mod driver_tests;
mod forecast_score_tests;
mod invoice_tests;
mod learning_cli_tests;
mod mcp_tests;
mod memory_index_tests;
mod model_tests;
mod monthly_tests;
mod output_manifest_tests;
mod portfolio_approval_tests;
mod portfolio_tests;
mod reporting_tests;
mod research_record_tests;
mod research_tests;
mod score_tests;
mod snapshot_driver_tests;
mod statement_tests;
mod tax_flow_tests;
mod tax_schedule_tests;
mod workspace_contract_tests;
mod workspace_data_tests;
mod workspace_record_tests;
mod xero_control_tests;
mod xero_files_tests;

const BASE: &str = include_str!("example.yaml");
const CASES: &str = include_str!("scenarios.yaml");
const ACTIONS: &str = include_str!("actions.yaml");

#[test]
fn each_action_expires_at_the_original_receipt_or_payment_due_week() {
    let rows = risk_week_actions(ACTIONS).unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| (r.week, r.rank, r.amount, r.shortfall))
            .collect::<Vec<_>>(),
        [(1, 1, 200., 50.), (1, 2, 100., 50.), (2, 1, 200., 50.)]
    );
    assert_eq!(
        rows[1].detail,
        "Pay B to West on its due date, 2026-03-09 (week 2), not in week 1"
    );
    let on_time = ACTIONS.replace("02-27", "03-02").replace("03-09", "03-08");
    assert!(risk_week_actions(&on_time).unwrap().is_empty());
    let unplaced = ACTIONS.replace("02-27, week: 3", "02-27, week: null");
    assert_eq!(risk_week_actions(&unplaced).unwrap().len(), 1);
    let omitted = ACTIONS.replace("02-27, week: 3", "02-27");
    assert_eq!(risk_week_actions(&omitted).unwrap().len(), 1);
    let buffered = ACTIONS.replace(
        "weeks: 3",
        "weeks: 3\n  facility_limit: 100\n  headroom_buffer: 50",
    );
    assert!(risk_week_actions(&buffered).unwrap().is_empty());
    assert_eq!(
        risk_week_actions(&buffered.replace("buffer: 50", "buffer: 51")).unwrap()[0].shortfall,
        1.
    );
}

#[test]
fn cap_tied_actions_by_source_and_match_each_posting_once() {
    let input = "
forecast:
  opening_cash: -10
  window_start: 2026-01-01
  weeks: 3
  receipts:
    - {name: A, amount: 2.675, start_week: 2, recurrence: weekly}
    - {name: B, amount: 2.675, start_week: 3}
  disbursements: [{name: X, amount: 2.67, start_week: 1}]
receivables:
  - {invoice: 3, customer: C, amount: 2.67, due_on: 2025-12-31, week: 3}
  - {invoice: 1, customer: C, amount: 2.67, due_on: 2025-12-31, week: 2}
  - {invoice: 2, customer: C, amount: 2.67, due_on: 2025-12-31, week: 3}
payables:
  - {bill: X, payee: West, amount: 2.67, due_on: 2026-02-01, week: 1}";
    let rows = risk_week_actions(input).unwrap();
    assert_eq!(
        rows.iter()
            .filter(|r| r.week == 1)
            .map(|r| r.source.as_str())
            .collect::<Vec<_>>(),
        [
            "payables bill X",
            "receivables invoice 1",
            "receivables invoice 2"
        ]
    );
    assert!(
        risk_week_actions(&input.replace("invoice: 3", "invoice: '1'"))
            .unwrap_err()
            .contains("duplicate")
    );
    let missing = input.replace("name: B, amount: 2.675", "name: B, amount: 12");
    assert!(
        risk_week_actions(&missing)
            .unwrap_err()
            .contains("no remaining")
    );
}

#[test]
fn refuse_invalid_or_unmatched_rows_even_without_a_shortfall() {
    let safe = ACTIONS.replace("opening_cash: 50", "opening_cash: 500");
    for (old, new) in [
        ("window_start: 2026-03-02", ""),
        ("weeks: 3", "weeks: 0"),
        ("opening_cash: 500", "opening_cash: .inf"),
        ("start_week: 3", "start_week: 0"),
        ("customer: East", "customer: ' '"),
        ("invoice: A", "invoice: true"),
        ("invoice: A", "invoice: 2.5"),
        ("bill: B", "bill: ''"),
        ("payee: West", "payee: null"),
        ("East, amount: 200", "East, amount: 0"),
        ("East, amount: 200", "East, amount: .inf"),
        ("East, amount: 200", "East, amount: 201"),
        ("West, amount: 100", "West, amount: 99"),
        ("03-09, week: 1", "03-09, week: 0"),
        ("03-09, week: 1", "03-09, week: null"),
        ("02-27, week: 3", "02-27, week: 4"),
        ("02-27", "02-30"),
        ("receivables:", "unknown: 1\nreceivables:"),
    ] {
        assert!(risk_week_actions(&safe.replace(old, new)).is_err(), "{new}");
    }
    let large = safe.replace(
        "opening_cash: 500",
        "opening_cash: -1e308\n  facility_limit: 0\n  headroom_buffer: 1e308",
    );
    assert!(risk_week_actions(&large).unwrap_err().contains("shortfall"));
    let ok = run(&["risk-week-actions", "rust/actions.yaml"]);
    assert!(ok.status.success() && ok.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&ok.stdout).unwrap()[1]["action"],
        "pay on due date"
    );
    let bad = run(&["risk-week-actions", "rust/example.yaml"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty() && !bad.stderr.is_empty());
}

#[test]
fn delay_leaves_the_horizon() {
    let result = cash13(BASE, Some(CASES)).unwrap();
    let [base, late] = result.scenarios.as_slice() else {
        panic!()
    };
    assert_eq!(base.ending_cash, 200.0);
    assert_eq!(base.first_negative_week, None);
    assert_eq!(late.ending_cash, -400.0);
    assert_eq!(late.first_negative_week, Some(3));
    let facility = late.facility.as_ref().unwrap();
    assert_eq!(facility.min_headroom, -150.0);
    assert_eq!(facility.first_headroom_breach_week, Some(3));
    assert_eq!(facility.headroom_breach_weeks, [3]);
}

#[test]
fn ties_zero_and_exact_buffer() {
    let result = cash13(
        "opening_cash: 0\nfacility_limit: 50\nheadroom_buffer: 50",
        None,
    )
    .unwrap();
    assert_eq!(result.weekly.len(), 13);
    let low = &result.scenarios[0];
    assert_eq!(low.min_week, 1);
    assert!(low.negative_weeks.is_empty());
    assert!(
        low.facility
            .as_ref()
            .unwrap()
            .headroom_breach_weeks
            .is_empty()
    );
}

#[test]
fn preserve_binary_projection_order() {
    let result = cash13(
        "opening_cash: 0.3
disbursements:
  - {name: A, start_week: 1, amount: 0.1}
  - {name: B, start_week: 1, amount: 0.2}",
        None,
    )
    .unwrap();
    // 0.3 - (0.1 + 0.2); 0.3 - 0.1 - 0.2 would give -2.7755575615628914e-17.
    assert_eq!(result.weekly[0].ending_cash, -5.551115123125783e-17);
    // The drift rounds to $0.00, so the week is not below zero.
    assert_eq!(result.scenarios[0].first_negative_week, None);
    assert!(result.scenarios[0].facility.is_none());
    assert!(!serde_json::to_string(&result).unwrap().contains("headroom"));
}

#[test]
fn runway_compares_to_the_cent() {
    let result = cash13(
        "opening_cash: 1000.30
weeks: 2
facility_limit: 100
headroom_buffer: 100
disbursements:
  - {name: Fake bill, start_week: 1, amount: 1000.10}
  - {name: Fake fee, start_week: 1, amount: 0.20}",
        Some("scenarios: [{name: One cent short, extra_payments: {1: 0.01}}]"),
    )
    .unwrap();
    let [drift, short] = result.scenarios.as_slice() else {
        panic!()
    };
    // Float drift leaves about -1.1e-13, which is $0.00 and headroom exactly on the buffer.
    assert!(drift.ending_cash < 0.0);
    assert_eq!(drift.first_negative_week, None);
    assert!(drift.negative_weeks.is_empty());
    let facility = drift.facility.as_ref().unwrap();
    assert_eq!(facility.first_headroom_breach_week, None);
    assert!(facility.headroom_breach_weeks.is_empty());
    // A genuine -$0.01 is below zero and leaves headroom a cent under the buffer.
    assert_eq!(short.first_negative_week, Some(1));
    assert_eq!(short.negative_weeks, [1, 2]);
    let facility = short.facility.as_ref().unwrap();
    assert_eq!(facility.first_headroom_breach_week, Some(1));
    assert_eq!(facility.headroom_breach_weeks, [1, 2]);
}

#[test]
fn half_cent_buffer_rounds_half_to_even_like_pandas() {
    // Python's round() would give 0.01 for both buffers.
    for (opening, buffer, breaches) in [(-100.0, 0.005, 0), (-99.99, 0.015, 1)] {
        let config = format!(
            "opening_cash: {opening}\nweeks: 1\nfacility_limit: 100\nheadroom_buffer: {buffer}"
        );
        let result = cash13(&config, None).unwrap();
        let facility = result.scenarios[0].facility.as_ref().unwrap();
        assert_eq!(facility.headroom_breach_weeks.len(), breaches, "{buffer}");
    }
}

#[test]
fn month_end_resets_after_leap_day_and_delay_moves_anchor() {
    let result = cash13(
        "opening_cash: 0
window_start: 2024-02-26
weeks: 7
receipts:
  - {name: A, start_week: 1, amount: 2, recurrence: monthly, anchor_date: 2000-01-31}
  - {name: A, start_week: 1, amount: 3, recurrence: quarterly, anchor_date: 2023-11-30}",
        Some("scenarios: [{name: Later, receipts: [{name: A, delay_weeks: 1}]}]"),
    )
    .unwrap();
    assert_eq!(result.weekly[0].receipts, 5.0);
    assert_eq!(result.weekly[4].receipts, 2.0);
    assert_eq!(result.scenarios[0].ending_cash, 7.0);
    assert_eq!(result.scenarios[1].ending_cash, 7.0);
}

#[test]
fn calendar_stops_at_last_representable_day() {
    let result = cash13(
        "opening_cash: 1
window_start: 9999-12-31
receipts: [{name: A, amount: 4, start_week: 1, recurrence: monthly, anchor_date: 9999-12-31}]",
        None,
    )
    .unwrap();
    assert_eq!(result.scenarios[0].ending_cash, 5.0);
}

#[test]
fn deadlines_past_the_last_representable_day_name_the_input_date() {
    let tax = |notice: &str| {
        au_fpa_pack::individual_trust_tax_schedule(&format!(
            "income_year: 2026
amount: 100
category: self_lodger
lodged_on: 2026-10-20
notice_given_on: {notice}"
        ))
        .unwrap_err()
    };
    let instalment = |notice: &str| {
        au_fpa_pack::payg_instalment_schedule(&format!(
            "instalment_income: {{2026-07: 1, 2026-08: 1, 2026-09: 1}}
notified_amounts: {{2026-09: {{amount: 50, notified_on: {notice}}}}}
deferred_bas_payer: false"
        ))
        .unwrap_err()
    };
    for (notice, expected) in [
        ("9999-12-10", "9999-12-31 falls outside reviewed holidays"),
        (
            "9999-12-11",
            "21 days after 9999-12-11 falls outside reviewed holidays",
        ),
        (
            "9999-12-31",
            "21 days after 9999-12-31 falls outside reviewed holidays",
        ),
    ] {
        assert_eq!(tax(notice), expected);
        assert_eq!(instalment(notice), expected);
    }
    let resubmitted = au_fpa_pack::payday_super_deadline(
        "payday: 2026-10-02
clearing_house_business_days: 1
rejected_payment: true
returned_on: 2026-10-08
resubmitted_on: 9999-12-31
calendar: {reviewed_from: 2026-07-01, reviewed_until: 9999-12-31, holidays: []}",
    );
    assert_eq!(
        resubmitted.unwrap_err(),
        "the day after 9999-12-31 falls outside the reviewed super calendar"
    );
}

#[test]
fn overrides_apply_to_all_matches_then_append_new_flows() {
    let result = cash13(
        "opening_cash: 100
weeks: 4
receipts:
  - {name: Rent, amount: 3, start_week: 1, recurrence: biweekly, end_week: 3}
  - {name: ' Rent ', amount: 4, start_week: 1}
disbursements: [{name: Rent, amount: 1, start_week: 1}]",
        Some(
            "scenarios:
  - name: ' Shift '
    opening_cash: -40
    receipts: [{name: Rent, delay_weeks: 1, amount_factor: 2}]
    add_receipts: [{name: Rent, amount: 1, start_week: 1}]
    add_disbursements: [{name: Fee, amount: 3, start_week: 1}]
    extra_receipts: {1: 4}
    extra_payments: {4: 2}",
        ),
    )
    .unwrap();
    assert_eq!(result.scenarios[0].ending_cash, 109.0);
    let change = &result.scenarios[1];
    assert_eq!(change.scenario, "Shift");
    assert_eq!(change.min_cash, -39.0);
    assert_eq!(change.ending_cash, -21.0);
    assert_eq!(change.negative_weeks, [1, 2, 3, 4]);
}

#[test]
fn invalid_forecasts_fail_before_output() {
    assert!(cash13("opening_cash: !estimate 1", None).is_err());
    assert!(cash13("[]", None).is_err());
    assert!(cash13("opening_cash: 1\nreceipts: null", None).is_err());
    assert!(cash13("opening_cash: 1\nwindow_start: 2024-1-2", None).is_err());
    assert!(cash13("opening_cash: 1\nwindow_start: null", None).is_ok());
    for bad in [
        "[]",
        "unknown: true",
        "opening_cash: 1",
        "weeks: 0",
        "weeks: 53",
        "weeks: true",
        "weeks: 1.0",
        "weeks: '2'",
        "facility_limit: -1",
        "headroom_buffer: 1",
        "headroom_buffer: .nan",
        "opening_drawn: 1",
        "opening_drawn: -1",
        "facility_limit: 100\nopening_drawn: .nan",
        "facility_draws: [{name: D, amount: 10, start_week: 1}]",
        "facility_repayments: [{name: R, amount: 10, start_week: 1}]",
        "window_start: 0000-01-01",
        "receipts: [{name: ' ', amount: 1, start_week: 1}]",
        "receipts: [{name: A, amount: '1', start_week: 1}]",
        "receipts: [{name: A, amount: true, start_week: 1}]",
        "receipts: [{name: A, amount: -1, start_week: 1}]",
        "receipts: [{name: A, amount: 1, start_week: 0}]",
        "receipts: [{name: A, amount: 1, start_week: 2, end_week: 1}]",
        "receipts: [{name: A, amount: 1, start_week: 1, recurrence: monthly}]",
        "window_start: 2024-01-01\nreceipts: [{name: A, amount: 1, start_week: 1, recurrence: quarterly}]",
        "receipts: [{name: A, amount: 1, start_week: 1, anchor_date: 2024-01-01}]",
    ] {
        assert!(
            cash13(&format!("opening_cash: 1\n{bad}"), None).is_err(),
            "{bad}"
        );
    }
    for bad in [
        "opening_cash: .nan",
        "opening_cash: 1.0e308\nfacility_limit: 1.0e308",
    ] {
        assert!(cash13(bad, None).is_err(), "{bad}");
    }
}

#[test]
fn matching_names_uses_python_whitespace_on_both_sides() {
    let config = r#"opening_cash: 0
weeks: 1
receipts:
  - {name: A, amount: 100, start_week: 1}
  - {name: "\u001cA", amount: 100, start_week: 1}
disbursements: [{name: Rent, amount: 100, start_week: 1}]"#;
    let change = r#"scenarios: [{name: Stress, receipts: [{name: "A\u001f", amount_factor: 0}]}]"#;
    let result = cash13(config, Some(change)).unwrap();
    assert_eq!(result.scenarios[1].ending_cash, -100.0);
    assert_eq!(result.scenarios[1].negative_weeks, [1]);
    assert!(cash13(&config.replace(r"\u001cA", r"\u001c"), None).is_err());
}

#[test]
fn eight_named_scenarios_succeed_and_nine_are_refused() {
    let eight = "scenarios: [{name: s1}, {name: s2}, {name: s3}, {name: s4}, {name: s5}, {name: s6}, {name: s7}, {name: s8}]";
    let result = cash13(BASE, Some(eight)).unwrap();
    assert_eq!(result.scenarios.len(), 9);
    assert_eq!(result.scenarios[0].scenario, "base");
    assert_eq!(result.scenarios[8].scenario, "s8");

    let nine = "scenarios: [{name: s1}, {name: s2}, {name: s3}, {name: s4}, {name: s5}, {name: s6}, {name: s7}, {name: s8}, {name: s9}]";
    let err = cash13(BASE, Some(nine)).unwrap_err();
    assert!(
        err.contains("at most 8 scenarios besides the base"),
        "{err}"
    );
}

#[test]
fn invalid_scenarios_reject_the_whole_batch() {
    assert!(cash13(BASE, Some("[]")).is_err());
    assert!(cash13(BASE, Some("scenarios: null")).is_err());
    assert!(cash13(BASE, Some("scenarios: [{name: A, extra_receipts: null}]")).is_err());
    for bad in [
        "{}",
        "scenarios: [{name: BASE}]",
        "scenarios: [{name: Stress, extra_payments: {1: 200, !x 1: 1}}]",
        "scenarios: [{name: Straße}, {name: STRASSE}]",
        "scenarios: [{name: s1}, {name: s2}, {name: s3}, {name: s4}, {name: s5}, {name: s6}, {name: s7}, {name: s8}, {name: s9}]",
        "scenarios: [{name: A}, {name: B, receipts: [{name: Rent}]}]",
        "scenarios: [{name: A, receipts: [{name: Sales}, {name: Sales}]}]",
        "scenarios: [{name: A, receipts: [{name: Sales, amount_factor: 1.0e308}]}]",
        "scenarios: [{name: A, extra_payments: {1: 2, 1: 3}}]",
        "scenarios: [{name: A, extra_payments: {0: 2}}]",
        "scenarios: [{name: A, extra_receipts: {4: 2}}]",
        "scenarios: [{name: A, add_receipts: [{name: A, amount: 1, start_week: 1, recurrence: monthly, anchor_date: 2024-01-31}]}]",
    ] {
        assert!(cash13(BASE, Some(bad)).is_err(), "{bad}");
    }
}

#[test]
fn delays_cannot_overflow_the_calendar() {
    let config = "opening_cash: 1
window_start: 9999-12-31
receipts: [{name: A, amount: 2, start_week: 1, recurrence: monthly, anchor_date: 9999-12-31}]";
    for delay in [1, 100_000_000, u64::MAX] {
        let cases =
            format!("scenarios: [{{name: Late, receipts: [{{name: A, delay_weeks: {delay}}}]}}]");
        assert!(cash13(config, Some(&cases)).is_err());
    }
}

#[test]
fn facility_draws_and_repayments_keep_cash_plus_unused_credit_constant() {
    let config = "opening_cash: 100
weeks: 3
facility_limit: 500
facility_draws: [{name: Line draw, amount: 200, start_week: 2}]
facility_repayments: [{name: Line repay, amount: 80, start_week: 3}]";
    let result = cash13(config, None).unwrap();
    let cash: Vec<f64> = result.weekly.iter().map(|w| w.ending_cash).collect();
    let drawn: Vec<Option<f64>> = result.weekly.iter().map(|w| w.drawn_balance).collect();
    let avail: Vec<Option<f64>> = result.weekly.iter().map(|w| w.available_facility).collect();
    let headroom: Vec<Option<f64>> = result.weekly.iter().map(|w| w.headroom).collect();
    assert_eq!(cash, [100.0, 300.0, 220.0]);
    assert_eq!(drawn, [Some(0.0), Some(200.0), Some(120.0)]);
    assert_eq!(avail, [Some(500.0), Some(300.0), Some(380.0)]);
    assert_eq!(headroom, [Some(600.0), Some(600.0), Some(600.0)]);
    assert_eq!(
        result.scenarios[0].facility.as_ref().unwrap().min_headroom,
        600.0
    );

    // Divergent cash and headroom troughs: cash trough in week 2, headroom trough in week 1.
    let split = "opening_cash: 100
weeks: 2
facility_limit: 500
opening_drawn: 150
headroom_buffer: 405
receipts: [{name: Sales, amount: 10, start_week: 2}]
disbursements: [{name: Bill, amount: 50, start_week: 1}]
facility_draws: [{name: Draw, amount: 200, start_week: 1}]
facility_repayments: [{name: Repay, amount: 200, start_week: 2}]";
    let split_res = cash13(split, None).unwrap();
    assert_eq!(split_res.scenarios[0].min_cash, 60.0);
    assert_eq!(split_res.scenarios[0].min_week, 2);
    let fac = split_res.scenarios[0].facility.as_ref().unwrap();
    assert_eq!(fac.min_headroom, 400.0);
    assert_eq!(fac.first_headroom_breach_week, Some(1));

    // Over-repayment by a cent fails; exact full repayment with float drift clamps to 0.
    let over = "opening_cash: 2000\nweeks: 1\nfacility_limit: 2000\nopening_drawn: 100\nfacility_repayments: [{name: Over, amount: 100.01, start_week: 1}]";
    assert!(
        cash13(over, None)
            .unwrap_err()
            .contains("exceed drawn balance in week 1")
    );
    let exact = "opening_cash: 2000\nweeks: 1\nfacility_limit: 2000\nopening_drawn: 1000.30\nfacility_repayments: [{name: A, amount: 1000.10, start_week: 1}, {name: B, amount: 0.20, start_week: 1}]";
    assert_eq!(
        cash13(exact, None).unwrap().weekly[0].drawn_balance,
        Some(0.0)
    );

    // Drawn debt exceeding facility_limit is refused at opening and on scheduled draws;
    // cent-exact float drift at the limit clamps cleanly.
    let over_open = "opening_cash: 100\nweeks: 1\nfacility_limit: 500\nopening_drawn: 600";
    assert!(
        cash13(over_open, None)
            .unwrap_err()
            .contains("opening_drawn exceeds facility_limit")
    );
    let over_draw = "opening_cash: 100\nweeks: 2\nfacility_limit: 500\nopening_drawn: 200\nfacility_draws: [{name: Too big, amount: 300.01, start_week: 2}]";
    assert!(
        cash13(over_draw, None)
            .unwrap_err()
            .contains("facility draws exceed facility_limit in week 2")
    );
    let exact_draw = "opening_cash: 100\nweeks: 1\nfacility_limit: 1000.30\nfacility_draws: [{name: A, amount: 1000.10, start_week: 1}, {name: B, amount: 0.20, start_week: 1}]";
    let exact_res = cash13(exact_draw, None).unwrap();
    assert_eq!(exact_res.weekly[0].drawn_balance, Some(1000.30));
    assert_eq!(exact_res.weekly[0].available_facility, Some(0.0));
    let at_cap = cash13(
        "opening_cash: 100\nweeks: 1\nfacility_limit: 500\nopening_drawn: 500",
        None,
    )
    .unwrap();
    assert_eq!(at_cap.weekly[0].available_facility, Some(0.0));
}

#[test]
fn auto_draw_keeps_unrounded_interest_at_the_cash_floor() {
    for floor in [0.0, 3000.0, 1_000_000.0, 1_000_000_000.0] {
        for (opening, rate, closing) in [
            (0.49, 0.52, 0.49),
            (0.50, 0.5199999999, 0.50),
            (0.50, 0.52, 0.50),
            (0.50, 0.5200000001, 0.50 + 0.5200000001 / 104.0),
            (0.51, 0.52, 0.5151),
            (946.50, 0.52, 955.965),
            (947.50, 0.52, 956.975),
        ] {
            let yaml = format!(
                "weeks: 1
opening_cash: {floor}
min_cash: {floor}
auto_draw: true
opening_drawn: {opening}
facility_limit: 5100
facility_rate: {rate}"
            );
            let result = cash13(&yaml, None).unwrap();
            let week = &result.weekly[0];
            let interest = week.facility_interest.unwrap();
            let draw = opening != closing;
            assert_eq!(week.drawn_balance, Some(closing), "{yaml}");
            assert_eq!(week.auto_draws, Some(if draw { interest } else { 0.0 }));
            assert_eq!(
                week.ending_cash,
                if draw { floor } else { floor - interest }
            );
        }
    }
}

#[test]
fn reported_draws_and_deficits_use_the_same_charge_as_cash() {
    for (debt, limit, rate, charge, draw, cash) in [
        (1300.0, 1301.75, 0.07, 1.75, 1.75, 0.0),
        (
            5_200_000_000_000_000.0,
            5_281_000_000_000_000.0,
            0.81,
            81_000_000_000_000.0,
            81_000_000_000_000.0,
            0.0,
        ),
        (18.50, 18.50, 0.52, 0.185, 0.0, -0.185),
        (1300.0, 1301.74, 0.07, 1.75, 1.74, -0.01),
    ] {
        let yaml = format!(
            "weeks: 1
opening_cash: 0
min_cash: 0
auto_draw: true
opening_drawn: {debt}
facility_limit: {limit}
facility_rate: {rate}"
        );
        let result = cash13(&yaml, None).expect("valid credit limit");
        let week = &result.weekly[0];
        assert_eq!(week.auto_draws, Some(draw), "{yaml}");
        assert_eq!(week.facility_draws, Some(draw));
        assert_eq!(week.facility_interest, Some(charge));
        assert_eq!(week.drawn_balance, Some(limit));
        assert_eq!(week.available_facility, Some(0.0));
        assert_eq!(week.ending_cash, cash);
        assert_eq!(week.net_cash, cash);
        assert_eq!(week.headroom, Some(cash));
    }
}

#[test]
fn facility_interest_respects_the_cap_and_sweep_threshold() {
    // The $0.015 charge leaves a $0.005 surplus on the two-cent receipt.
    for (receipt, limit, draw, sweep) in [
        (0.0, 1.51, 0.01, 0.0),
        (0.02, 10.0, 0.0, 0.0),
        (0.03, 10.0, 0.0, 0.015),
    ] {
        let yaml = format!(
            "weeks: 1
opening_cash: 3000
min_cash: 3000
auto_draw: true
sweep_surplus: true
opening_drawn: 1.50
facility_limit: {limit}
facility_rate: 0.52
receipts: [{{name: Payment, amount: {receipt}, start_week: 1}}]"
        );
        let result = cash13(&yaml, None).unwrap();
        let week = &result.weekly[0];
        assert!((week.auto_draws.unwrap() - draw).abs() < 1e-15);
        assert!((week.auto_repayments.unwrap() - sweep).abs() < 1e-15);
        assert_eq!(week.drawn_balance, Some(1.50 + draw - sweep));
        assert_eq!(week.ending_cash, 3000.0 + (receipt - 0.015 + draw - sweep));
    }
}

#[test]
fn split_receipts_preserve_half_cent_ties() {
    for (opening, second, next_draw) in [(29.50, 0.20, 0.29), (80.50, 0.70, 0.81)] {
        let yaml = format!(
            "weeks: 2
opening_cash: 3000
min_cash: 3000
opening_drawn: {opening}
facility_limit: 100
facility_rate: 0.52
auto_draw: true
sweep_surplus: true
receipts:
  - {{name: First, amount: 0.10, start_week: 1}}
  - {{name: Second, amount: {second}, start_week: 1}}"
        );
        let result = cash13(&yaml, None).unwrap();
        let week = &result.weekly[0];
        assert_eq!(week.auto_draws, Some(0.0));
        assert_eq!(week.auto_repayments, Some(0.0));
        assert_eq!(week.drawn_balance, Some(opening));
        assert_eq!(result.weekly[1].receipts, 0.0);
        assert!((result.weekly[1].auto_draws.unwrap() - next_draw).abs() < 1e-15);
    }
}

#[test]
fn action_forecasts_reject_overflow_before_converting_policy_totals() {
    for side in ["receipts", "disbursements"] {
        let yaml = format!(
            "forecast:
  window_start: 2026-07-06
  weeks: 2
  opening_cash: 0
  facility_limit: 100
  min_cash: 0
  auto_draw: true
  {side}:
    - {{name: A, amount: 1e308, start_week: 2}}
    - {{name: B, amount: 1e308, start_week: 2}}
receivables: []
payables: []"
        );
        assert_eq!(
            risk_week_actions(&yaml).unwrap_err(),
            "non-finite projection in week 2"
        );
        let finite = yaml.replace("1e308", "8e307");
        assert!(risk_week_actions(&finite).unwrap().is_empty());
    }
}

#[test]
fn borrowing_base_keeps_draw_and_sweep_independent() {
    use au_fpa_pack::{BorrowingBaseConfig, borrowing_base_forecast, load_cash13_config};

    let base = BorrowingBaseConfig {
        inventory_advance_rate: 0.5,
        ..Default::default()
    };
    for (policy, draw, repay) in [("auto_draw", 10.0, 0.0), ("sweep_surplus", 0.0, 15.0)] {
        let yaml = format!(
            "window_start: 2026-07-06
weeks: 2
opening_cash: 90
min_cash: 100
opening_drawn: 20
facility_limit: 100
headroom_buffer: 5
{policy}: true
receipts: [{{name: Sale, amount: 30, start_week: 2}}]"
        );
        let cfg = load_cash13_config(&yaml).unwrap();
        let rows = borrowing_base_forecast(&cfg, &[], &base, Some(&[200.0; 2])).unwrap();
        assert_eq!(rows[0].facility_draws, draw);
        assert_eq!(rows[1].facility_repayments, repay);
        assert_eq!(rows[1].drawn_balance, 20.0 + draw - repay);
        assert_eq!(rows[1].ending_cash, 120.0 + draw - repay);
    }
}

#[test]
fn week_two_uses_carried_cash_principal_and_capacity() {
    let repayment = "opening_cash: 1000
opening_drawn: 5.20
receipts: [{name: Sale, amount: 4.59, start_week: 1}]
facility_repayments: [{name: Principal, amount: 4.55, start_week: 1}]";
    let payment = "opening_cash: 3000.20
disbursements: [{name: Cost, amount: 2000.70, start_week: 1}]";
    let capped = "opening_cash: 1000\nopening_drawn: 1.50";
    for (setup, rate, limit, first_draw, principal, next_draw, interest) in [
        (repayment, 0.40, 10.0, 0.0, 0.65, 0.0, 0.005),
        (payment, 0.52, 10.0, 0.50, 0.50, 0.0, 0.005),
        (
            payment,
            0.5200000001,
            10.0,
            0.50,
            0.50,
            0.5200000001 / 104.0,
            5_200_000_001.0 / 1_040_000_000_000.0,
        ),
        (capped, 0.52, 1.52, 0.015, 1.515, 0.0, 0.01515),
        (capped, 0.52, 1.5199999999, 0.015, 1.515, 0.0, 0.01515),
        (
            capped,
            0.52,
            1.5200000001,
            0.015,
            1.515,
            0.0050000001,
            0.01515,
        ),
    ] {
        let yaml = format!(
            "{setup}
weeks: 2
min_cash: 1000
auto_draw: true
facility_limit: {limit}
facility_rate: {rate}"
        );
        let result = cash13(&yaml, None).expect("valid two-week forecast");
        let (first, second) = (&result.weekly[0], &result.weekly[1]);
        assert!(
            (second.auto_draws.expect("auto draw") - next_draw).abs() < 1e-15,
            "{yaml}"
        );
        assert!(
            (first.auto_draws.expect("auto draw") - first_draw).abs() < 1e-15,
            "{yaml}"
        );
        assert_eq!(first.ending_cash, 1000.0, "{yaml}");
        assert_eq!(first.drawn_balance, Some(principal), "{yaml}");
        assert_eq!(second.facility_interest, Some(interest), "{yaml}");
    }
}

#[test]
fn cumulative_interest_waits_until_the_week_after_a_half_cent() {
    // Thirteen charges of 1/2600 reach exactly half a cent.
    let yaml = "weeks: 14
opening_cash: 1
min_cash: 1
auto_draw: true
opening_drawn: 1
facility_limit: 2
facility_rate: 0.02";
    let result = cash13(yaml, None).expect("valid fourteen-week forecast");
    for row in &result.weekly[..13] {
        assert_eq!(row.auto_draws, Some(0.0), "week {}", row.week);
    }
    assert_eq!(result.weekly[12].ending_cash, 0.995);
    let draw = result.weekly[13].auto_draws.expect("auto draw");
    assert!((draw - 14.0 / 2600.0).abs() < 1e-15, "week 14 draw {draw}");
    assert_eq!(result.weekly[13].ending_cash, 1.0);
}

#[test]
fn sweep_clips_to_exact_debt_after_scheduled_repayment() {
    for (debt, sweep, closing) in [(1.03, 0.0, 0.005), (1.0300000001, 0.0050000001, 0.0)] {
        let yaml = format!(
            "weeks: 2
opening_cash: 1
min_cash: 1
opening_drawn: {debt}
sweep_surplus: true
facility_limit: 2
facility_rate: 0.52
headroom_buffer: 0.10
facility_repayments: [{{name: Principal, amount: 1.025, start_week: 1}}]
receipts: [{{name: Sale, amount: 2, start_week: 2}}]"
        );
        let result = cash13(&yaml, None).expect("valid sweep forecast");
        assert_eq!(result.weekly[0].auto_repayments, Some(0.0));
        let paid = result.weekly[1].auto_repayments.expect("auto repayment");
        assert!((paid - sweep).abs() < 1e-15, "{yaml}");
        assert_eq!(result.weekly[1].drawn_balance, Some(closing), "{yaml}");
    }
}

#[test]
fn half_cent_cash_shortfall_remains_visible_without_a_draw() {
    let yaml = "weeks: 1
opening_cash: 0.995
min_cash: 1
auto_draw: true
facility_limit: 2";
    let result = cash13(yaml, None).expect("valid half-cent forecast");
    assert_eq!(result.weekly[0].auto_draws, Some(0.0));
    assert_eq!(result.weekly[0].ending_cash, 0.995);
}

#[test]
fn facility_rate_deducts_weekly_interest_and_validates_bounds() {
    let yaml = "opening_cash: 100
weeks: 2
facility_limit: 500
opening_drawn: 200
facility_rate: 0.052
facility_draws: [{name: Draw, amount: 100, start_week: 1}]
facility_repayments: [{name: Repay, amount: 50, start_week: 2}]";
    let res = cash13(yaml, None).unwrap();
    assert!((res.weekly[0].facility_interest.unwrap() - 0.20).abs() < 1e-12);
    assert!((res.weekly[1].facility_interest.unwrap() - 0.30).abs() < 1e-12);
    assert!((res.weekly[0].ending_cash - 199.80).abs() < 1e-12);
    assert!((res.weekly[1].ending_cash - 149.50).abs() < 1e-12);
    assert!((res.weekly[1].headroom.unwrap() - 399.50).abs() < 1e-12);

    let neg_zero = cash13(
        "opening_cash: 100\nweeks: 1\nfacility_limit: 500\nopening_drawn: 200\nfacility_rate: -0.0",
        None,
    )
    .unwrap();
    let nz = neg_zero.weekly[0].facility_interest.unwrap();
    assert_eq!(nz, 0.0);
    assert!(!nz.is_sign_negative());

    let full_rate = cash13(
        "opening_cash: 100\nweeks: 1\nfacility_limit: 500\nopening_drawn: 52\nfacility_rate: 1.0",
        None,
    )
    .unwrap();
    assert!((full_rate.weekly[0].facility_interest.unwrap() - 1.0).abs() < 1e-12);

    for (bad, msg) in [
        (
            "opening_cash: 100\nfacility_rate: 0.08",
            "facility_rate needs a facility_limit",
        ),
        (
            "opening_cash: 100\nfacility_limit: 500\nfacility_rate: -0.01",
            "between 0 and 1",
        ),
        (
            "opening_cash: 100\nfacility_limit: 500\nfacility_rate: 1.01",
            "between 0 and 1",
        ),
        (
            "opening_cash: 100\nfacility_limit: 500\nfacility_rate: .nan",
            "finite",
        ),
        (
            "opening_cash: 100\nfacility_limit: 500\nfacility_rate: .inf",
            "finite",
        ),
        (
            "opening_cash: 100\nfacility_limit: 500\nfacility_rate: -.inf",
            "finite",
        ),
    ] {
        assert!(cash13(bad, None).unwrap_err().contains(msg), "{bad}");
    }
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn liquidity_policy_auto_draw_sweep_and_covenants() {
    let yaml = "opening_cash: 100
weeks: 4
facility_limit: 100
headroom_buffer: 10
min_cash: 50
auto_draw: true
sweep_surplus: true
min_liquidity: 80
receipts:
  - {name: Sales, amount: 10, start_week: 1, recurrence: weekly}
  - {name: Windfall, amount: 200, start_week: 4}
disbursements:
  - {name: Tax, amount: 200, start_week: 3}
";
    let res = cash13(yaml, None).unwrap();
    assert_eq!(res.weekly[0].auto_draws, Some(0.0));
    assert_eq!(res.weekly[0].auto_repayments, Some(0.0));
    assert_eq!(res.weekly[2].auto_draws, Some(100.0));
    assert_eq!(res.weekly[2].ending_cash, 30.0);
    assert_eq!(res.weekly[2].drawn_balance, Some(100.0));
    assert_eq!(res.weekly[2].min_liquidity_breach, Some(true));
    assert_eq!(res.weekly[3].auto_repayments, Some(100.0));
    assert_eq!(res.weekly[3].ending_cash, 140.0);
    assert_eq!(res.weekly[3].drawn_balance, Some(0.0));
    assert_eq!(res.weekly[3].min_liquidity_breach, Some(false));
    let cov = res.scenarios[0].liquidity_covenant.as_ref().unwrap();
    assert_eq!(cov.first_min_liquidity_breach_week, Some(3));
    assert_eq!(cov.min_liquidity_breach_weeks, vec![3]);

    // Without facility, min_liquidity evaluates ending_cash directly.
    let no_fac = cash13("opening_cash: 50\nweeks: 1\nmin_liquidity: 60", None).unwrap();
    assert_eq!(no_fac.weekly[0].min_liquidity_breach, Some(true));
    assert_eq!(
        no_fac.scenarios[0]
            .liquidity_covenant
            .as_ref()
            .unwrap()
            .min_liquidity_breach_weeks,
        vec![1]
    );

    // Validation & overflow & reforecast fail-closed checks.
    for (bad, msg) in [
        ("opening_cash: 100\nmin_cash: -1", "min_cash"),
        ("opening_cash: 100\nmin_liquidity: -1", "min_liquidity"),
        (
            "opening_cash: 100\nmin_cash: 50\nauto_draw: true",
            "auto_draw and sweep_surplus need a facility_limit",
        ),
        (
            "opening_cash: 100\nfacility_limit: 100\nauto_draw: true",
            "auto_draw needs min_cash",
        ),
        (
            "opening_cash: 1e308\nweeks: 1\nfacility_limit: 1e308\nmin_cash: 50\nauto_draw: true\nreceipts: [{name: Big, amount: 1e308, start_week: 1}]",
            "non-finite projection in week 1",
        ),
    ] {
        assert!(cash13(bad, None).unwrap_err().contains(msg), "{bad}");
    }

    let reforecast_yaml = "forecast:
  opening_cash: 100
  weeks: 2
  window_start: 2026-11-02
  facility_limit: 100
  min_cash: 50
  auto_draw: true
actuals_by_week:
  2026-11-02: {receipts: 0, disbursements: 0, ending_cash: 100}
predicted: []
invoices: []
receipts: []
open_invoices: []
";
    assert!(
        au_fpa_pack::reforecast_from_actuals(reforecast_yaml)
            .unwrap_err()
            .contains("auto_draw or sweep_surplus")
    );
}
