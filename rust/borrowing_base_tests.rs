use jiff::civil::Date;

use crate::{
    BorrowingBaseConfig, Config, Flow, ReceivableItem, borrowing_base_forecast,
    borrowing_base_schedule, load_cash13_config,
};

fn d(y: i16, m: i8, day: i8) -> Date {
    Date::new(y, m, day).unwrap()
}

fn base_cfg() -> Config {
    load_cash13_config(
        "opening_cash: 10000\n\
         weeks: 4\n\
         window_start: 2026-07-06\n\
         facility_limit: 50000\n\
         opening_drawn: 20000\n\
         headroom_buffer: 5000\n",
    )
    .unwrap()
}

fn ar_item(inv: &str, amount: f64, issued: Date, week: Option<usize>) -> ReceivableItem {
    ReceivableItem {
        invoice: inv.into(),
        amount,
        issued_on: issued,
        week,
    }
}

#[test]
fn schedule_ages_receivables_excludes_collected_and_caps_at_facility_limit() {
    let cfg = base_cfg();
    let ar = vec![
        ar_item("INV-FRESH", 40_000.0, d(2026, 6, 15), Some(3)),
        ar_item("INV-AGING", 30_000.0, d(2026, 4, 20), None),
        ar_item("INV-FUTURE", 10_000.0, d(2026, 7, 25), None),
    ];
    let bb = BorrowingBaseConfig {
        ar_advance_rate: 0.85,
        max_ar_age_days: 90,
        inventory_advance_rate: 0.50,
        reserves: 2_000.0,
    };
    let inv = [10_000.0, 10_000.0, 10_000.0, 0.0];
    let sched = borrowing_base_schedule(&cfg, &ar, &bb, Some(&inv)).unwrap();
    assert_eq!(
        (sched[0].eligible_ar, sched[0].ineligible_ar),
        (70_000.0, 0.0)
    );
    assert_eq!(
        (sched[0].borrowing_base, sched[0].effective_limit),
        (62_500.0, 50_000.0)
    );
    assert_eq!(
        (sched[1].eligible_ar, sched[1].ineligible_ar),
        (40_000.0, 30_000.0)
    );
    assert_eq!(
        (sched[1].borrowing_base, sched[1].effective_limit),
        (37_000.0, 37_000.0)
    );
    assert_eq!(
        (sched[2].eligible_ar, sched[2].borrowing_base),
        (10_000.0, 11_500.0)
    );
    assert_eq!(sched[3].borrowing_base, 6_500.0);
}

#[test]
fn forecast_detects_overadvance_respects_auto_draw_sweep_and_min_liquidity() {
    let mut cfg = load_cash13_config(
        "opening_cash: 5000\n\
         weeks: 3\n\
         window_start: 2026-07-06\n\
         facility_limit: 50000\n\
         opening_drawn: 15000\n\
         min_cash: 4000\n\
         min_liquidity: 8000\n\
         auto_draw: true\n\
         sweep_surplus: true\n",
    )
    .unwrap();
    cfg.disbursements
        .push(Flow::once("Rent".into(), 6_000.0, 1));
    cfg.receipts.push(Flow::once("Big".into(), 10_000.0, 2));
    let ar = vec![ar_item("INV-1", 20_000.0, d(2026, 4, 20), None)];
    let rows = borrowing_base_forecast(&cfg, &ar, &BorrowingBaseConfig::default(), None).unwrap();
    assert_eq!(
        (rows[0].effective_limit, rows[0].facility_draws),
        (17_000.0, 2_000.0)
    );
    assert_eq!(
        (rows[0].drawn_balance, rows[0].ending_cash),
        (17_000.0, 1_000.0)
    );
    assert!(!rows[0].overadvance_breach);
    assert_eq!(rows[0].min_liquidity_breach, Some(true));
    assert_eq!(
        (rows[1].effective_limit, rows[1].facility_repayments),
        (0.0, 7_000.0)
    );
    assert_eq!(
        (rows[1].drawn_balance, rows[1].overadvance),
        (10_000.0, 10_000.0)
    );
    assert!(rows[1].overadvance_breach);
}

#[test]
fn borrowing_base_validation_rejects_bad_configs_and_inventory() {
    let mut no_start = base_cfg();
    no_start.window_start = None;
    let ok = BorrowingBaseConfig::default();
    assert!(borrowing_base_schedule(&no_start, &[], &ok, None).is_err());

    let cfg = base_cfg();
    for bad in [
        BorrowingBaseConfig {
            ar_advance_rate: 0.0,
            ..Default::default()
        },
        BorrowingBaseConfig {
            max_ar_age_days: 0,
            ..Default::default()
        },
        BorrowingBaseConfig {
            inventory_advance_rate: 1.5,
            ..Default::default()
        },
        BorrowingBaseConfig {
            reserves: -1.0,
            ..Default::default()
        },
    ] {
        assert!(borrowing_base_schedule(&cfg, &[], &bad, None).is_err());
    }
    assert!(borrowing_base_schedule(&cfg, &[], &ok, Some(&[1.0])).is_err());
    assert!(borrowing_base_schedule(&cfg, &[], &ok, Some(&[1.0, -2.0, 0.0, 0.0])).is_err());
}

#[test]
fn borrowing_base_validation_rejects_bad_receivables_overflow_and_over_repay() {
    let cfg = base_cfg();
    let ok = BorrowingBaseConfig::default();
    let bad_sets = [
        vec![ar_item("  ", 10.0, d(2026, 7, 1), None)],
        vec![
            ar_item("A", 10.0, d(2026, 7, 1), None),
            ar_item(" A ", 20.0, d(2026, 7, 1), None),
        ],
        vec![ar_item("A", 0.0, d(2026, 7, 1), None)],
        vec![ar_item("A", 10.0, d(2026, 7, 1), Some(9))],
    ];
    for set in &bad_sets {
        assert!(borrowing_base_schedule(&cfg, set, &ok, None).is_err());
    }

    let mut no_facility =
        load_cash13_config("opening_cash: 100\nweeks: 2\nwindow_start: 2026-07-06").unwrap();
    assert_eq!(
        borrowing_base_schedule(&no_facility, &[], &ok, None).unwrap()[0].effective_limit,
        0.0
    );
    no_facility.opening_cash = f64::MAX;
    no_facility
        .receipts
        .push(Flow::once("Huge".into(), f64::MAX, 1));
    assert!(borrowing_base_forecast(&no_facility, &[], &ok, None).is_err());

    let mut over_repay = base_cfg();
    over_repay
        .facility_repayments
        .push(Flow::once("TooMuch".into(), 25_000.0, 1));
    assert!(borrowing_base_forecast(&over_repay, &[], &ok, None).is_err());

    let mut with_rate = base_cfg();
    with_rate.facility_rate = Some(0.08);
    assert!(
        borrowing_base_forecast(&with_rate, &[], &ok, None)
            .unwrap_err()
            .contains("borrowing_base_forecast does not support facility_rate")
    );
}

#[test]
fn issued_on_keeps_its_accepted_dates_and_refusals() {
    let read = |issued_on: &str| {
        serde_json::from_value::<ReceivableItem>(serde_json::json!({
            "invoice": "A", "amount": 1.0, "issued_on": issued_on, "week": null,
        }))
        .map(|item| item.issued_on)
        .map_err(|error| error.to_string())
    };
    assert_eq!(read("2027-6-30"), Ok(d(2027, 6, 30)));
    for (text, message) in [
        ("20270630", "input contains invalid characters"),
        ("2027-06-30T00:00:00", "trailing input"),
        ("2027-06-31", "input is out of range"),
        // Too late for the calendar to hold.
        (
            "+10000-01-01",
            "+10000-01-01 is outside years -9999 to 9999",
        ),
    ] {
        assert_eq!(read(text), Err(message.to_owned()));
    }
}

#[test]
fn schedule_ages_receivables_past_the_last_calendar_day() {
    let cfg =
        load_cash13_config("opening_cash: 10000\nweeks: 5\nwindow_start: 9999-12-01").unwrap();
    let receivables = [
        ar_item("A", 1_000.0, d(9999, 9, 30), None),
        ar_item("B", 200.0, d(9999, 12, 31), None),
        ar_item("C", 30.0, d(9999, 12, 10), Some(4)),
        ar_item("D", 4.0, d(9999, 10, 7), None),
    ];
    let schedule =
        borrowing_base_schedule(&cfg, &receivables, &BorrowingBaseConfig::default(), None).unwrap();
    let ageing: Vec<_> = schedule
        .iter()
        .map(|row| (row.eligible_ar, row.ineligible_ar))
        .collect();
    // Week 5 ends on the fourth day of year 10000.
    assert_eq!(
        ageing,
        [
            (1_004.0, 0.0),
            (1_034.0, 0.0),
            (1_034.0, 0.0),
            (1_004.0, 0.0),
            (204.0, 1_000.0),
        ]
    );
}

#[test]
fn amounts_past_the_float_range_are_refused() {
    let issued = d(2026, 7, 1);
    let huge = [
        ar_item("A", 1.7e308, issued, None),
        ar_item("B", 1.7e308, issued, None),
    ];
    let base = BorrowingBaseConfig::default();
    // The facility limit caps the available credit but must not hide the overflow.
    let error = borrowing_base_schedule(&base_cfg(), &huge, &base, None).unwrap_err();
    assert_eq!(error, "non-finite borrowing base in week 1");
}
