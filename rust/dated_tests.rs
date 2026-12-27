use super::run;
use au_fpa_pack::{cash_floor_bands, collections};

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
fn collecting_sooner_only_helps_when_the_receipt_enters_the_window() {
    let source = RECEIVABLES
        .replace("window_end: 2026-10-14", "window_end: 2026-10-03")
        .replace("days_sooner: [7, 14]", "days_sooner: [1, 7]");
    let rows = collections(&source).unwrap().levers;
    // A pays on 10 October. Only a week earlier covers the rent on 3 October.
    assert_eq!((rows[0].floor_after, rows[0].gain), (-70.0, 0.0));
    assert_eq!((rows[2].floor_after, rows[2].gain), (30.0, 100.0));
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
    // X pays on 1 March, before its due date, so collecting sooner cannot move it later.
    assert_eq!((rows[1].floor_after, rows[1].gain), (1.0, 0.0));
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

#[test]
fn a_receipt_expected_before_its_due_date_never_moves_later() {
    let result = collections(
        "opening_cash: 50\nwindow_start: 2026-10-01\nwindow_end: 2026-10-14\ndays_sooner: [1, 30]\n\
         events:\n\
         - {id: sale, date: 2026-10-05, receipts: 50, payments: 0}\n\
         - {id: bill, date: 2026-10-06, receipts: 0, payments: 90}\n\
         receivables: [{debtor: Bolt, id: sale, due_date: 2026-10-20}]\n",
    )
    .unwrap();
    for lever in &result.levers {
        assert_eq!((lever.floor_before, lever.floor_after), (10.0, 10.0));
        assert_eq!(lever.gain, 0.0);
    }
    assert_eq!(result.levers.len(), 2);
}
