use crate::{
    Flow, Recurrence, apply_scenario, cash13, cash13_from_config, expand_flow, load_cash13_config,
};
use chrono::NaiveDate;

const BASE: &str = r#"
opening_cash: 100
weeks: 4
facility_limit: 60
headroom_buffer: 40
window_start: 2024-02-26
receipts:
  - {name: '  Sales ', start_week: 1, amount: 90, recurrence: biweekly, end_week: 3}
  - {name: Sales, start_week: 1, amount: 10}
disbursements:
  - {name: Rent, start_week: 2, amount: 120}
"#;

#[test]
fn delayed_flows_stay_available_for_another_forecast() {
    let cfg = load_cash13_config(BASE).unwrap();
    let before = serde_json::to_string(&cfg).unwrap();
    assert_eq!(cfg.receipts[0].name, "Sales");
    let case = r#"
name: Later
receipts: [{name: ' Sales ', delay_weeks: 2, amount_factor: 0.5}]
disbursements: [{name: Rent, amount_factor: 1.25}]
opening_cash: 125
add_receipts: [{name: ' Sales', start_week: 1, amount: 7}]
add_disbursements: [{name: Levy, start_week: 4, amount: 4}]
extra_receipts: {4: 3, 3: 2}
extra_payments: {1: 5}
"#;
    let adjusted = apply_scenario(&cfg, case).unwrap();
    assert_eq!(serde_json::to_string(&cfg).unwrap(), before);
    assert_eq!(adjusted.opening_cash, 125.0);
    assert_eq!(adjusted.receipts[0].end_week, Some(5));
    assert_eq!(adjusted.receipts[1].start_week, 3);
    assert_eq!(adjusted.receipts[1].end_week, None);
    assert_eq!(adjusted.receipts[2].name, "Sales");
    assert_eq!(adjusted.receipts[3].name, "extra receipt week 3");
    assert_eq!(adjusted.disbursements[2].name, "extra payment week 1");
    let result = cash13_from_config(&adjusted, None).unwrap();
    let expected = [127.0, -23.0, 29.0, 28.0];
    assert_eq!(result.weekly.len(), expected.len());
    for (week, amount) in result.weekly.iter().zip(expected) {
        assert_eq!(week.ending_cash, amount);
    }
    let trough = &result.scenarios[0];
    assert_eq!(trough.facility.as_ref().unwrap().headroom_breach_weeks, [2]);
    assert_eq!(trough.negative_weeks, [2]);
    let yaml = format!("scenarios:\n- {}", case.trim().replace('\n', "\n  "));
    let original = cash13(BASE, Some(&yaml)).unwrap();
    let mut record = serde_json::to_value(trough).unwrap();
    record["scenario"] = "Later".into();
    assert_eq!(
        record,
        serde_json::to_value(&original.scenarios[1]).unwrap()
    );
}

#[test]
fn a_delay_moves_the_anchor_once_and_keeps_the_original_day() {
    let base = load_cash13_config(
        "opening_cash: 0\nwindow_start: 2024-01-29\nweeks: 12
receipts: [{name: Fee, amount: 42, start_week: 1, recurrence: monthly, anchor_date: 2024-01-24}]",
    )
    .unwrap();
    let result = apply_scenario(
        &base,
        "name: Delay\nreceipts: [{name: Fee, delay_weeks: 1}]",
    )
    .unwrap();
    let flow = &result.receipts[0];
    assert_eq!(flow.anchor_date, NaiveDate::from_ymd_opt(2024, 1, 31));
    assert_eq!(flow.start_week, 2);
    let amounts = expand_flow(flow, result.weeks, result.window_start).unwrap();
    assert_eq!(amounts, [0., 0., 0., 0., 42., 0., 0., 0., 42., 0., 0., 0.]);
    assert_eq!(expand_flow(flow, 2, result.window_start).unwrap(), [0., 0.]);
    assert!(expand_flow(flow, 2, None).is_err());
}

#[test]
fn a_failed_scenario_does_not_replace_the_base() {
    let cfg = load_cash13_config(BASE).unwrap();
    let before = serde_json::to_value(&cfg).unwrap();
    for bad in [
        "name: ' '",
        "name: none\nopening_cash: .nan",
        "name: none\nreceipts: [{name: Absent}]",
        "name: none\nreceipts: [{name: Sales}, {name: 'Sales '}]",
        "name: none\ndisbursements: [{name: Rent, amount_factor: 1e308}]",
        "name: none\nextra_receipts: {0: 10}",
        "name: none\nextra_payments: {5: 10}",
        "name: none\nextra_payments: {1: -10}",
        "name: none\nextra_payments: {1: 1, 1: 2}",
        "name: none\nextra_payments: {1: 1, !tag 1: 2}",
        "name: none\nadd_disbursements: [{name: Alarm, start_week: 1, amount: -1}]",
        "name: none\nreceipts: [{name: Sales, delay_weeks: 18446744073709551615}]",
        "name: none\nreceipts: [{name: Sales, delay_weeks: 18446744073709551613}]",
    ] {
        assert!(apply_scenario(&cfg, bad).is_err(), "{bad}");
    }
    assert_eq!(serde_json::to_value(&cfg).unwrap(), before);
}

#[test]
fn typed_inputs_check_dates_and_week_limits_before_expanding() {
    let mut flow = Flow::once("Separate".into(), 100., 1);
    for weeks in [0, 53, usize::MAX] {
        assert!(expand_flow(&flow, weeks, None).is_err());
    }
    let mut cfg = load_cash13_config("opening_cash: -20").unwrap();
    cfg.window_start = NaiveDate::from_ymd_opt(0, 12, 31);
    assert!(cash13_from_config(&cfg, None).is_err());
    flow.anchor_date = NaiveDate::from_ymd_opt(10000, 1, 1);
    flow.recurrence = Recurrence::Quarterly;
    assert!(expand_flow(&flow, 52, NaiveDate::from_ymd_opt(9999, 12, 31)).is_err());
    cfg.window_start = None;
    cfg.opening_cash = f64::INFINITY;
    assert!(apply_scenario(&cfg, "name: Good\nopening_cash: 1").is_err());
}

#[test]
fn load_rejects_bad_flows_and_an_infinite_opening_balance() {
    for bad in [
        "opening_cash: 1\nweeks: 0",
        "opening_cash: 1\nweeks: true",
        "opening_cash: 1\nweeks: '2'",
        "opening_cash: 1\nweeks: 2.0",
        "opening_cash: false",
        "opening_cash: '5'",
        "opening_cash: 1\nfacility_limit: true",
        "opening_cash: 1\nfacility_limit: '5'",
        "opening_cash: 1\nfacility_limit: 10\nheadroom_buffer: true",
        "opening_cash: 1\nfacility_limit: 10\nheadroom_buffer: '5'",
        "opening_cash: 1\nwindow_start: 0",
        "opening_cash: 1\nwindow_start: '2026-07-01T00:00:00'",
        "opening_cash: 1\nreceipts: [{name: Rent, start_week: 0, amount: 1}]",
        "opening_cash: .inf",
        "opening_cash: 1\nreceipts: null",
    ] {
        assert!(load_cash13_config(bad).is_err(), "{bad}");
        assert!(cash13(bad, None).is_err(), "{bad}");
    }
}

#[test]
fn a_scenario_can_reduce_a_flow_before_the_first_forecast() {
    let base = load_cash13_config(
        "opening_cash: 1e308\nreceipts: [{name: Large, start_week: 1, amount: 1e308}]",
    )
    .unwrap();
    assert!(cash13_from_config(&base, None).is_err());
    let smaller = apply_scenario(
        &base,
        "name: Test\nreceipts: [{name: Large, amount_factor: 0.5}]",
    )
    .unwrap();
    let forecast = cash13_from_config(&smaller, None).unwrap();
    assert_eq!(forecast.weekly[0].ending_cash, 1.5e308);
}

#[test]
fn the_reusable_forecast_preserves_extra_receipt_order_and_duplicate_names() {
    let cfg = load_cash13_config(BASE).unwrap();
    let moved = apply_scenario(&cfg, "name: Later\nextra_receipts: {4: 4, 2: 2}").unwrap();
    let follow = apply_scenario(
        &moved,
        "name: Again\nreceipts: [{name: Sales, delay_weeks: 1}]",
    )
    .unwrap();
    assert_eq!(follow.receipts[2].name, "extra receipt week 2");
    assert_eq!(follow.receipts[3].name, "extra receipt week 4");
    assert_eq!(
        expand_flow(&follow.receipts[0], 4, None).unwrap(),
        [0., 90., 0., 90.]
    );
    assert_eq!(
        cash13_from_config(&follow, None).unwrap().weekly[1].receipts,
        102.0
    );
}

#[test]
fn later_overrides_match_every_row_including_an_earlier_extra() {
    let cfg = load_cash13_config(
        "opening_cash: 0\nreceipts: [{name: extra receipt week 2, start_week: 2, amount: 10}]",
    )
    .unwrap();
    let first = apply_scenario(&cfg, "name: More\nextra_receipts: {2: 20}").unwrap();
    let second = apply_scenario(
        &first,
        "name: Less\nreceipts: [{name: extra receipt week 2, amount_factor: 0.5}]",
    )
    .unwrap();
    let amounts: Vec<_> = second.receipts.iter().map(|flow| flow.amount).collect();
    assert_eq!(amounts, [5., 10.]);
}
