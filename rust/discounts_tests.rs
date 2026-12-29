use jiff::civil::Date;

use crate::{PayableBill, evaluate_early_pay_discounts, implied_annual_rate, load_cash13_config};

fn d(y: i16, m: i8, day: i8) -> Date {
    Date::new(y, m, day).unwrap()
}

fn bill(id: &str, payee: &str, amount: f64, issued: Date, rate: f64) -> PayableBill {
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
fn discounted_payment_includes_interest_on_automatic_draws() -> Result<(), String> {
    let bills = [bill("Bill", "Supplier", 5100.0, d(2026, 7, 6), 0.02)];
    // The week 2 draw of $4,998 costs $7.69 in week 3 at 8%.
    for (limit, rate, weeks, floor, safe) in [
        (4998.0, 0.0, 13, 3000.00, true),
        (4998.0, 0.08, 13, 3000.00, false),
        (5005.68, 0.08, 13, 3000.00, false),
        (5005.69, 0.08, 13, 3000.00, true),
        (5100.0, 0.08, 13, 3000.00, true),
        (4998.0, 0.08, 3, 3000.00, false),
        // Round half-cent interest the same way as the weekly forecast.
        (5010.49, 0.13, 13, 3000.00, true),
        (5010.49, 0.13, 13, 3000.01, false),
    ] {
        let cfg = load_cash13_config(&format!(
            "opening_cash: {floor}
window_start: 2026-07-06
weeks: {weeks}
min_cash: {floor}
min_liquidity: {floor}
facility_limit: {limit}
facility_rate: {rate}
auto_draw: true
sweep_surplus: true
receipts:
  - {{name: Receipt, amount: 5100, start_week: 4}}
disbursements:
  - {{name: Bill, amount: 5100, start_week: 5}}"
        ))?;
        let rows = evaluate_early_pay_discounts(&cfg, &bills, 0.08)?;
        assert_eq!(rows[0].liquidity_safe, safe, "limit {limit}, rate {rate}");
        assert_eq!(rows[0].recommend, safe, "limit {limit}, rate {rate}");
    }
    Ok(())
}

#[test]
fn scheduled_flows_only_block_the_conflicting_discount() -> Result<(), String> {
    let bills = [
        bill("Large", "Supplier", 5100.0, d(2026, 7, 6), 0.02),
        bill("Small", "Supplier", 100.0, d(2026, 7, 6), 0.02),
    ];
    for (receipt_week, schedule) in [
        (
            4,
            "facility_limit: 5100
facility_draws:
  - {name: Committed, amount: 200, start_week: 3}",
        ),
        // Sweeping the $102 saving leaves $98 drawn, short of the $150 repayment.
        (
            5,
            "facility_limit: 6000
opening_drawn: 200
sweep_surplus: true
facility_repayments:
  - {name: Committed, amount: 150, start_week: 6}",
        ),
    ] {
        let cfg = load_cash13_config(&format!(
            "opening_cash: 3000
window_start: 2026-07-06
min_cash: 3000
auto_draw: true
{schedule}
receipts:
  - {{name: Receipt, amount: 5200, start_week: {receipt_week}}}
disbursements:
  - {{name: Both bills, amount: 5200, start_week: 5}}"
        ))?;
        let rows = evaluate_early_pay_discounts(&cfg, &bills, 0.08)?;
        assert_eq!(rows.len(), 2);
        for (row, (name, safe)) in rows.iter().zip([("Large", false), ("Small", true)]) {
            assert_eq!(row.bill, name);
            assert_eq!(row.liquidity_safe, safe, "{name}, {schedule}");
            assert_eq!(row.recommend, safe, "{name}, {schedule}");
        }
    }
    Ok(())
}

#[test]
fn large_payment_only_overflows_when_moved_to_another_week() -> Result<(), String> {
    // The base forecast balances. Moving the bill into week 2 overflows payments.
    let mut cfg = load_cash13_config(
        "opening_cash: 0
window_start: 2026-07-06
weeks: 3
min_cash: 0
facility_limit: 10000
auto_draw: true
receipts:
  - {name: Receipt, amount: 1.79e308, start_week: 2}
disbursements:
  - {name: Payment, amount: 1.79e308, start_week: 2}",
    )?;
    for auto_draw in [false, true] {
        cfg.auto_draw = auto_draw;
        let mut bills = [bill("Bill", "Supplier", 1e306, d(2026, 7, 6), 0.02)];
        let error = evaluate_early_pay_discounts(&cfg, &bills, 0.0).unwrap_err();
        assert_eq!(error, "non-finite projection in week 2");

        // Days 10 and 11 fall in week 2. Only the saving changes the week's total.
        bills[0].net_days = 11;
        let rows = evaluate_early_pay_discounts(&cfg, &bills, 0.0)?;
        assert!(rows[0].liquidity_safe && rows[0].recommend);
    }
    Ok(())
}

#[test]
fn overflow_precedes_a_later_draw() -> Result<(), String> {
    // On the base path the receipt clears the debt before the scheduled draw.
    let bills = [bill("Bill", "Supplier", 1e306, d(2026, 7, 6), 0.02)];
    for (prior, payment) in [("0", "1.79e308"), ("1e306", "1.78e308")] {
        let cfg = load_cash13_config(&format!(
            "opening_cash: 0
window_start: 2026-07-06
weeks: 4
opening_drawn: 10000
facility_limit: 10000
sweep_surplus: true
disbursements:
  - {{name: Prior, amount: {prior}, start_week: 1}}
  - {{name: Payment, amount: {payment}, start_week: 2}}
receipts:
  - {{name: Receipt, amount: 1.795e308, start_week: 3}}
facility_draws:
  - {{name: Committed, amount: 10000, start_week: 4}}"
        ))?;
        let error = evaluate_early_pay_discounts(&cfg, &bills, 0.0).unwrap_err();
        assert_eq!(error, "non-finite projection in week 2");
    }
    Ok(())
}

#[test]
fn overflow_precedes_a_draw_in_the_same_week() -> Result<(), String> {
    // Paying early prevents the sweep in week 2, so the week 3 draw also exceeds the limit.
    let cfg = load_cash13_config(
        "opening_cash: 0
window_start: 2026-07-06
weeks: 3
opening_drawn: 10000
facility_limit: 10000
sweep_surplus: true
receipts:
  - {name: Receipt, amount: 10000, start_week: 2}
disbursements:
  - {name: Payment, amount: 1.79e308, start_week: 3}
facility_draws:
  - {name: Committed, amount: 10000, start_week: 3}",
    )?;
    let bills = [bill("Bill", "Supplier", 1e306, d(2026, 7, 6), 0.02)];
    let error = evaluate_early_pay_discounts(&cfg, &bills, 0.0).unwrap_err();
    assert_eq!(error, "non-finite projection in week 3");
    Ok(())
}

#[test]
fn saving_can_overflow_headroom_even_when_cash_is_finite() -> Result<(), String> {
    let cfg = load_cash13_config(
        "opening_cash: 1.785e308
window_start: 2026-07-06
weeks: 3
facility_limit: 1e306
sweep_surplus: true
receipts:
  - {name: Receipt, amount: 1e306, start_week: 2}
disbursements:
  - {name: Bill, amount: 1e306, start_week: 2}",
    )?;
    let mut bills = [bill("Bill", "Supplier", 1e306, d(2026, 7, 6), 0.5)];
    bills[0].net_days = 11;
    let error = evaluate_early_pay_discounts(&cfg, &bills, 0.0).unwrap_err();
    assert_eq!(error, "non-finite projection in week 2");
    Ok(())
}

#[test]
fn financing_cost_only_rejects_an_unrepresentable_result() -> Result<(), String> {
    let cfg = load_cash13_config("opening_cash: 0\nwindow_start: 2026-07-06")?;
    let mut bills = [bill("Bill", "Supplier", 1e306, d(2026, 7, 6), 0.02)];
    bills[0].net_days = 2010;
    for rate in [0.1, 1.0] {
        let rows = evaluate_early_pay_discounts(&cfg, &bills, rate)?;
        let expected = 9.8e305 * rate * (2000.0 / 365.0);
        assert!((rows[0].financing_cost / expected - 1.0).abs() < 1e-14);
        assert!((rows[0].net_saving / (2e304 - expected) - 1.0).abs() < 1e-14);
    }
    let error = evaluate_early_pay_discounts(&cfg, &bills, 100.0).unwrap_err();
    assert_eq!(error, "non-finite financing cost");
    Ok(())
}

#[test]
fn discount_rounds_the_unscaled_amount_to_cents() -> Result<(), String> {
    let cfg = load_cash13_config("opening_cash: 100\nwindow_start: 2026-07-06\nweeks: 6")?;
    let mut bills = [bill("Bill", "Supplier", 5.35, d(2026, 7, 6), 0.5)];
    bills[0].net_days = 60;
    let rows = evaluate_early_pay_discounts(&cfg, &bills, 0.0)?;
    assert_eq!(rows[0].discount_amount, 2.67);
    assert_eq!(rows[0].net_payment, 2.68);
    Ok(())
}

#[test]
fn large_balances_do_not_round_to_infinity_at_the_cash_floor() -> Result<(), String> {
    let cfg = load_cash13_config(
        "opening_cash: 1e307\nwindow_start: 2026-07-06\nweeks: 6\nmin_cash: 9.5e306",
    )?;
    let mut bills = [bill("Bill", "Supplier", 1e306, d(2026, 7, 6), 0.02)];
    bills[0].net_days = 60;
    let rows = evaluate_early_pay_discounts(&cfg, &bills, 0.0)?;
    assert!(!rows[0].liquidity_safe);
    Ok(())
}

#[test]
fn discount_preserves_exact_operating_flows() -> Result<(), String> {
    let mut offer = bill("Bill", "Supplier", 100.0, d(2026, 7, 6), 0.02);
    offer.discount_days = 0;
    offer.net_days = 7;
    // At a net receipt of 98, half a cent of interest triggers no draw and
    // closing cash rounds down to 1000.00. Keep genuine fractions either side.
    for (receipt, overhead, offset, safe) in [
        (1040.00, 942.00, 0.0, false),
        (1040.07, 942.07, 0.0, false),
        (1040.13, 942.13, 0.0, false),
        (1040.069, 942.07, 0.0, true),
        (1040.071, 942.07, 0.0, true),
        (1039.99, 942.00, 1e16, true),
        (1040.01, 942.00, 1e16, true),
    ] {
        let cfg = load_cash13_config(&format!(
            "opening_cash: 1000.01
window_start: 2026-07-06
weeks: 2
min_cash: 1000.01
opening_drawn: 2
facility_limit: 500
facility_rate: 0.13
auto_draw: true
receipts:
  - {{name: Sales, amount: {receipt}, start_week: 1}}
  - {{name: Offset in, amount: {offset}, start_week: 1}}
disbursements:
  - {{name: Overhead, amount: {overhead}, start_week: 1}}
  - {{name: Offset out, amount: {offset}, start_week: 1}}
  - {{name: Bill, amount: 100, start_week: 2}}"
        ))?;
        let rows = evaluate_early_pay_discounts(&cfg, std::slice::from_ref(&offer), 0.08)?;
        assert_eq!(rows[0].liquidity_safe, safe, "receipt {receipt}");
        assert_eq!(rows[0].recommend, safe, "receipt {receipt}");
    }
    Ok(())
}

#[test]
fn auto_draw_still_requires_the_rounded_cash_floor() -> Result<(), String> {
    let cfg = load_cash13_config(
        "opening_cash: 99.125
window_start: 2026-07-06
weeks: 3
facility_limit: 10
min_cash: 1.13
auto_draw: true",
    )?;
    let bills = [bill("Bill", "Supplier", 100.0, d(2026, 7, 6), 0.02)];
    let rows = evaluate_early_pay_discounts(&cfg, &bills, 0.0)?;
    assert!(!rows[0].liquidity_safe && !rows[0].recommend);
    Ok(())
}

#[test]
fn offsetting_large_flows_do_not_hide_an_early_payment() -> Result<(), String> {
    let cfg = load_cash13_config(
        "opening_cash: 0
window_start: 2026-07-06
weeks: 3
receipts:
  - {name: Receipt, amount: 1e19, start_week: 2}
disbursements:
  - {name: Payment, amount: 1e19, start_week: 2}",
    )?;
    let bills = [bill("Bill", "Supplier", 100.0, d(2026, 7, 6), 0.02)];
    let rows = evaluate_early_pay_discounts(&cfg, &bills, 0.0)?;
    assert!(!rows[0].liquidity_safe && !rows[0].recommend);
    Ok(())
}

#[test]
fn large_liquidity_covenant_stays_finite() -> Result<(), String> {
    let cfg = load_cash13_config("opening_cash: 9e306\nmin_liquidity: 9.5e306\nweeks: 2")?;
    let path = crate::cash13_from_config(&cfg, None)?;
    assert_eq!(path.weekly.len(), 2);
    for week in path.weekly {
        assert_eq!(week.min_liquidity_breach, Some(true));
    }
    Ok(())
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
    for (issued_on, message) in [
        (
            d(9999, 12, 31),
            "discount_due_on date overflow: 10 days after 9999-12-31 is past 9999-12-31",
        ),
        (
            d(9999, 12, 16),
            "net_due_on date overflow: 30 days after 9999-12-16 is past 9999-12-31",
        ),
    ] {
        let set = [PayableBill {
            issued_on,
            ..base.clone()
        }];
        assert_eq!(
            evaluate_early_pay_discounts(&cfg, &set, 0.08).unwrap_err(),
            message
        );
    }
}

#[test]
fn issued_on_keeps_its_accepted_dates_and_refusals() {
    let read = |issued_on: &str| {
        serde_json::from_value::<PayableBill>(serde_json::json!({
            "bill": "A", "payee": "P", "amount": 1.0, "issued_on": issued_on,
            "discount_rate": 0.02, "discount_days": 10, "net_days": 30,
        }))
        .map(|bill| bill.issued_on)
        .map_err(|error| error.to_string())
    };
    assert_eq!(read("2027-6-30"), Ok(d(2027, 6, 30)));
    for (text, message) in [
        ("20270630", "input contains invalid characters"),
        ("2027-06-30T00:00:00", "trailing input"),
        ("2027-06-31", "input is out of range"),
    ] {
        assert_eq!(read(text), Err(message.to_owned()));
    }
}
