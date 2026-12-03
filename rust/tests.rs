use au_fpa_pack::{cash_floor_bands, cash13, collections, risk_week_actions};
use std::process::Command;

mod invoice_tests;
mod score_tests;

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
    assert_eq!(result.scenarios[0].first_negative_week, Some(1));
    assert!(result.scenarios[0].facility.is_none());
    assert!(!serde_json::to_string(&result).unwrap().contains("headroom"));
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
fn invalid_scenarios_reject_the_whole_batch() {
    assert!(cash13(BASE, Some("[]")).is_err());
    assert!(cash13(BASE, Some("scenarios: null")).is_err());
    assert!(cash13(BASE, Some("scenarios: [{name: A, extra_receipts: null}]")).is_err());
    for bad in [
        "{}",
        "scenarios: [{name: BASE}]",
        "scenarios: [{name: Stress, extra_payments: {1: 200, !x 1: 1}}]",
        "scenarios: [{name: Straße}, {name: STRASSE}]",
        "scenarios: [{name: A}, {name: B}, {name: C}, {name: D}]",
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

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_au-fpa-pack"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn command_reads_both_files_and_reports_errors_without_partial_json() {
    for flag in ["--help", "-h", "--version"] {
        let result = run(&[flag]);
        assert!(result.status.success());
        assert!(!result.stdout.is_empty());
    }
    for args in [
        vec!["cash13", "rust/example.yaml"],
        vec![
            "cash13",
            "rust/example.yaml",
            "--scenarios",
            "rust/scenarios.yaml",
        ],
    ] {
        let result = run(&args);
        assert!(result.status.success(), "{result:?}");
        assert!(result.stderr.is_empty());
        let json: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(json["scenarios"][0]["ending_cash"], 200.0);
    }
    for args in [
        vec![],
        vec!["cash13", "missing.yaml"],
        vec!["cash13", "rust/example.yaml", "--wrong"],
        vec!["unknown", "rust/example.yaml"],
        vec![
            "cash13",
            "rust/example.yaml",
            "--scenarios",
            "rust/example.yaml",
        ],
    ] {
        let result = run(&args);
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
}

const DELAYS: &str = include_str!("delays.yaml");

#[test]
fn whole_paths_use_the_first_run_at_each_floor() {
    let bands = cash_floor_bands(DELAYS).unwrap();
    let summary = bands.summary;
    assert_eq!(summary.runs_below_zero, 107);
    assert_eq!(summary.runs_below_buffer, 107);
    assert_eq!(summary.floor.p50, -50.0);
    assert_eq!(summary.floor.p90, 50.0);
    assert_eq!(summary.representative_runs.p10, 2);
    assert_eq!(summary.representative_runs.p50, 2);
    assert_eq!(summary.representative_runs.p90, 0);
    assert_eq!(bands.paths.len(), 2);
    assert_eq!(bands.paths[0].lows.p10, -50.0);
    assert_eq!(bands.paths[1].lows.p10, 50.0);
    assert_eq!(bands.paths[1].week_end, "2026-10-10");
}

#[test]
fn round_each_amount_half_up_before_netting() {
    let bands = cash_floor_bands(
        "opening_cash: -1.005\nwindow_start: 2026-10-01\nwindow_end: 2026-10-01
seed: 9223372036854775807
events: [{id: a, date: 2026-10-01, receipts: 2.015, payments: 1.005}]
delays: []
buffer: 0.0049",
    )
    .unwrap();
    assert_eq!(bands.summary.runs, 1000);
    assert_eq!(bands.summary.floor.p50, 0.0);
    assert_eq!(bands.summary.runs_below_zero, 0);
    assert_eq!(bands.summary.runs_below_buffer, 0);
}

#[test]
fn last_week_can_end_on_the_last_calendar_date() {
    let bands = cash_floor_bands(
        "opening_cash: 0\nwindow_start: 9999-12-31\nwindow_end: 9999-12-31
events: []\ndelays: []\nseed: 0\nruns: 1",
    )
    .unwrap();
    assert_eq!(bands.paths[0].week_end, "9999-12-31");
    assert_eq!(bands.summary.floor.p50, 0.0);
}

#[test]
fn empty_weeks_carry_the_last_close_and_a_first_day_receipt_counts() {
    let config = "opening_cash: -10
window_start: 2026-01-01
window_end: 2026-01-23
events:
  - {id: early, date: 2026-01-01, receipts: 20, payments: 0}
  - {id: late, date: 2026-01-17, receipts: 90, payments: 0}
  - {id: outside, date: 2026-01-24, receipts: 0, payments: 500}
delays: [{ids: [outside], low_days: 0, high_days: 366, basis: Example}]
seed: 7
runs: 100000";
    let result = cash_floor_bands(config).unwrap();
    assert_eq!(result.summary.runs_below_zero, 0);
    assert_eq!(result.summary.representative_runs.p90, 0);
    let lows: Vec<_> = result.paths.iter().map(|p| p.lows.p10).collect();
    assert_eq!(lows, [10.0, 10.0, 10.0, 100.0]);
}

#[test]
fn only_in_window_events_affect_the_daily_low() {
    let config = DELAYS
        .replace("2026-10-10", "2026-10-04")
        .replace("low_days: 0", "low_days: 4")
        .replace(
            "events:",
            "events:\n  - {id: later, date: 2026-10-05, receipts: 0, payments: 500}",
        );
    let bands = cash_floor_bands(&config).unwrap();
    assert_eq!(bands.summary.runs_below_zero, 200);
    assert_eq!(bands.summary.floor.p90, -50.0);
    assert_eq!(bands.paths[0].lows.p90, -50.0);
}

#[test]
fn refuses_invalid_event_schedules() {
    for config in [
        "[]",
        "{",
        "opening_cash: !estimate 1",
        "events: null",
        "delays: null",
    ] {
        assert!(cash_floor_bands(config).is_err());
    }
    for (from, to) in [
        ("id: bill", "id: 123"),
        ("opening_cash: 100", "opening_cash: 9007199254740993"),
        ("events:", "extra: 1\nevents:"),
        ("2026-10-10", "2026-09-30"),
        ("2026-10-04", "2026-09-30"),
        ("2026-10-04", "2026-02-30"),
        ("2026-10-04", "null"),
        ("id: bill", "id: invoice"),
        ("id: bill", "id: ''"),
        ("receipts: 100", "receipts: -1"),
        ("payments: 150", "payments: .inf"),
        ("opening_cash: 100", "opening_cash: .nan"),
        ("opening_cash: 100", "buffer: -1\nopening_cash: 0"),
        ("[invoice]", "[missing]"),
        ("[invoice]", "[invoice, invoice]"),
        ("[invoice]", "[]"),
        ("Example payment window", "''"),
        ("high_days: 9", "high_days: 367"),
        ("low_days: 0", "low_days: 10"),
        ("seed: 7", "seed: 9223372036854775808"),
        ("runs: 200", "runs: 0"),
        ("runs: 200", "runs: 100001"),
    ] {
        assert!(
            cash_floor_bands(&DELAYS.replace(from, to)).is_err(),
            "{from} -> {to}"
        );
    }
}

#[test]
fn delay_command_only_writes_complete_results() {
    let out = run(&["cash-floor-bands", "rust/delays.yaml"]);
    assert!(out.status.success(), "{out:?}");
    let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["summary"]["runs_below_zero"], 107);
    assert_eq!(data["paths"][0]["p50"], -50.0);
    let bad = run(&["cash-floor-bands", "rust/example.yaml"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
}

const RECEIVABLES: &str = include_str!("collections.yaml");

#[test]
fn empty_first_close_counts_and_a_shift_stops_at_the_start() {
    let source = r#"
opening_cash: 10
window_start: 0001-01-01
window_end: 0001-01-02
events:
  - {id: sale, date: 0001-01-02, receipts: 5, payments: 0}
receivables:
  - {id: sale, debtor: A, due_date: 0001-01-01}
days_sooner: [366]
"#;
    let row = &collections(source).unwrap().levers[0];
    assert_eq!(
        (row.floor_before, row.floor_after, row.gain),
        (10.0, 15.0, 5.0)
    );
    // A sub-cent invoice still counts towards lateness but cannot change posted cash.
    let tiny = collections(&source.replace("receipts: 5", "receipts: 0.004")).unwrap();
    assert_eq!(tiny.debtors[0].weighted_days_late, 1.0);
    assert_eq!(tiny.levers[0].gain, 0.0);
    assert!(collections(&source.replace("id: sale", "id: ''")).is_err());
}

#[test]
fn collections_rank_ties_and_reset_between_debtors() {
    let result = collections(RECEIVABLES).unwrap();
    assert_eq!(result.debtors[0].debtor, "A");
    assert_eq!(result.debtors[0].weighted_days_late, 9.0);
    assert_eq!(result.debtors[1].late_amount, 0.0);
    let rows: Vec<_> = result
        .levers
        .iter()
        .map(|x| {
            (
                x.debtor.as_str(),
                x.days_sooner,
                x.floor_before,
                x.floor_after,
                x.gain,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("A", 7, -70.0, 30.0, 100.0),
            ("B", 7, -70.0, -70.0, 0.0),
            ("A", 14, -70.0, 30.0, 100.0),
            ("B", 14, -70.0, -70.0, 0.0),
        ]
    );
}

#[test]
fn collections_clip_to_start_and_due_even_across_the_window() {
    let result = collections(
        r#"
opening_cash: 1
window_start: 2026-03-01
window_end: 2026-03-02
events:
  - {id: early, date: 2026-03-01, receipts: 20, payments: 0}
  - {id: late, date: 2026-03-03, receipts: 1.005, payments: 0}
  - {id: other, date: 2026-03-02, receipts: 3, payments: 0}
  - {id: bill, date: 2026-03-01, receipts: 0, payments: 20}
receivables:
  - {id: early, debtor: X, due_date: 2026-03-04}
  - {id: late, debtor: Y, due_date: 2026-02-28}
  - {id: other, debtor: Y, due_date: 2026-03-02}
days_sooner: [366]
"#,
    )
    .unwrap();
    let y = &result.debtors[0];
    assert_eq!(
        (y.debtor.as_str(), y.invoices, y.max_days_late),
        ("Y", 2, 3)
    );
    assert_eq!(
        (y.amount, y.late_amount, y.weighted_days_late),
        (4.005, 1.005, 0.75)
    );
    let rows = &result.levers;
    assert_eq!(
        (rows[0].floor_before, rows[0].floor_after, rows[0].gain),
        (1.0, 2.01, 1.01)
    );
    assert_eq!((rows[1].floor_after, rows[1].gain), (-19.0, -20.0));
}

#[test]
fn equal_gains_follow_amount_days_then_name() {
    let source = RECEIVABLES
        .replace("due_date: 2026-10-01", "due_date: 2026-10-09")
        .replace("due_date: 2026-10-05", "due_date: 2026-10-03")
        .replace("debtor: A", "debtor: Z")
        .replace("days_sooner: [7, 14]", "days_sooner: [1]");
    let rows = collections(&source).unwrap().levers;
    assert_eq!(rows[0].gain, rows[1].gain);
    assert_eq!((&rows[0].debtor[..], &rows[1].debtor[..]), ("B", "Z"));
}

#[test]
fn collections_reject_invalid_schedules() {
    for (old, new) in [
        ("2026-10-14", "2026-09-30"),
        ("id: rent", "id: invoice-a"),
        ("id: invoice-b, debtor", "id: invoice-a, debtor"),
        ("id: invoice-b, debtor", "id: missing, debtor"),
        ("id: invoice-b, debtor", "id: rent, debtor"),
        ("debtor: B", "debtor: '  '"),
        ("[7, 14]", "[]"),
        ("[7, 14]", "[7, 7]"),
        ("[7, 14]", "[0]"),
        ("[7, 14]", "[367]"),
        ("[7, 14]", "[true]"),
    ] {
        assert!(
            collections(&RECEIVABLES.replace(old, new)).is_err(),
            "{new}"
        );
    }
    let out = run(&["collections", "rust/collections.yaml"]);
    assert!(out.status.success(), "{out:?}");
    let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["levers"][0]["gain"], 100.0);
    let bad = run(&["collections", "rust/delays.yaml"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
}
