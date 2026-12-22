use chrono::NaiveDate;

use crate::{PayableBill, evaluate_early_pay_discounts, implied_annual_rate, load_cash13_config};

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn bill(id: &str, payee: &str, amount: f64, issued: NaiveDate, rate: f64) -> PayableBill {
    PayableBill {
        bill: id.into(),
        payee: payee.into(),
        amount,
        issued_on: issued,
        discount_rate: rate,
        discount_days: 10,
        net_days: 30,
    }
}

#[test]
fn implied_apr_and_ranking_match_exact_discount_formula() {
    let apr = implied_annual_rate(0.02, 10, 30).unwrap();
    assert!((apr - (0.02 / 0.98) * (365.0 / 20.0)).abs() < 1e-12);
    assert!(implied_annual_rate(0.0, 10, 30).is_err());
    assert!(implied_annual_rate(1.0, 10, 30).is_err());
    assert!(implied_annual_rate(0.02, 30, 30).is_err());

    let cfg = load_cash13_config(
        "opening_cash: 50000\n\
         weeks: 6\n\
         window_start: 2026-07-06\n\
         min_cash: 5000\n\
         disbursements:\n\
           - {name: B1, amount: 10000, recurrence: once, start_week: 5}\n\
           - {name: B2, amount: 20000, recurrence: once, start_week: 5}\n",
    )
    .unwrap();
    let bills = vec![
        bill("B1-B", "Small Supplier", 10_000.0, d(2026, 7, 6), 0.02),
        bill("B1-A", "Tied Supplier", 10_000.0, d(2026, 7, 6), 0.02),
        bill("B2", "Big Supplier", 20_000.0, d(2026, 7, 6), 0.02),
        bill("B3-LOW", "Cheap Terms", 10_000.0, d(2026, 7, 6), 0.002),
    ];
    let ranked = evaluate_early_pay_discounts(&cfg, &bills, 0.08).unwrap();
    assert_eq!(ranked[0].bill, "B2");
    assert_eq!(ranked[1].bill, "B1-A");
    assert_eq!(ranked[2].bill, "B1-B");
    assert_eq!(ranked[3].bill, "B3-LOW");
    assert!(ranked[0].recommend && ranked[0].liquidity_safe);
    assert!(!ranked[3].recommend && ranked[3].net_saving < 0.0);
    assert_eq!(ranked[0].discount_amount, 400.0);
    assert_eq!(ranked[0].net_payment, 19_600.0);
    assert_eq!(ranked[0].implied_apr, 0.372449);
}

#[test]
fn liquidity_guard_blocks_exhausted_revolver_and_manual_cash_breach() {
    let cfg_auto = load_cash13_config(
        "opening_cash: 2500\n\
         weeks: 4\n\
         window_start: 2026-07-06\n\
         facility_limit: 5000\n\
         min_cash: 2000\n\
         auto_draw: true\n\
         disbursements:\n\
           - {name: BigBill, amount: 6000, recurrence: once, start_week: 4}\n",
    )
    .unwrap();
    let target = vec![PayableBill {
        discount_days: 7,
        net_days: 28,
        ..bill("B-EXH", "Supplier", 6_000.0, d(2026, 7, 6), 0.02)
    }];
    let res = evaluate_early_pay_discounts(&cfg_auto, &target, 0.08).unwrap();
    assert!(!res[0].liquidity_safe && !res[0].recommend);

    let cfg_manual = load_cash13_config(
        "opening_cash: 7000\n\
         weeks: 4\n\
         window_start: 2026-07-06\n\
         facility_limit: 50000\n\
         min_cash: 2000\n\
         auto_draw: false\n\
         disbursements:\n\
           - {name: BigBill, amount: 6000, recurrence: once, start_week: 4}\n",
    )
    .unwrap();
    assert!(!evaluate_early_pay_discounts(&cfg_manual, &target, 0.08).unwrap()[0].liquidity_safe);

    let old = vec![bill("B-OLD", "Past Supplier", 1_000.0, d(2026, 6, 1), 0.02)];
    let res_old = evaluate_early_pay_discounts(&cfg_manual, &old, 0.08).unwrap();
    assert!(res_old[0].discount_week < 1 && !res_old[0].liquidity_safe);
}

#[test]
fn discount_validation_rejects_bad_inputs_and_handles_empty_and_no_facility_floor() {
    let no_start = load_cash13_config("opening_cash: 1000\nweeks: 2").unwrap();
    assert!(evaluate_early_pay_discounts(&no_start, &[], 0.08).is_err());

    let cfg = load_cash13_config(
        "opening_cash: 1000\nweeks: 4\nwindow_start: 2026-07-06\nmin_cash: 900\n",
    )
    .unwrap();
    assert!(evaluate_early_pay_discounts(&cfg, &[], -0.01).is_err());
    assert!(evaluate_early_pay_discounts(&cfg, &[], f64::NAN).is_err());
    assert!(
        evaluate_early_pay_discounts(&cfg, &[], 0.08)
            .unwrap()
            .is_empty()
    );

    let tight = vec![bill("B-TIGHT", "Supplier", 500.0, d(2026, 7, 6), 0.02)];
    assert!(!evaluate_early_pay_discounts(&cfg, &tight, 0.08).unwrap()[0].liquidity_safe);

    let valid = bill("B1", "Payee", 100.0, d(2026, 7, 6), 0.02);
    for set in [
        vec![PayableBill {
            bill: " ".into(),
            ..valid.clone()
        }],
        vec![
            valid.clone(),
            PayableBill {
                bill: " B1 ".into(),
                ..valid.clone()
            },
        ],
        vec![PayableBill {
            payee: "  ".into(),
            ..valid.clone()
        }],
        vec![PayableBill {
            amount: 0.0,
            ..valid.clone()
        }],
        vec![PayableBill {
            discount_rate: 1.0,
            ..valid
        }],
    ] {
        assert!(evaluate_early_pay_discounts(&cfg, &set, 0.08).is_err());
    }
}

#[test]
fn discount_rejects_date_overflow() {
    let cfg = load_cash13_config("opening_cash: 1000\nweeks: 2\nwindow_start: 2026-07-06").unwrap();
    let base = bill("B1", "Payee", 100.0, d(2026, 7, 6), 0.02);
    for issued in [NaiveDate::MAX, NaiveDate::MAX - chrono::Days::new(15)] {
        let set = [PayableBill {
            issued_on: issued,
            ..base.clone()
        }];
        assert!(evaluate_early_pay_discounts(&cfg, &set, 0.08).is_err());
    }
}
