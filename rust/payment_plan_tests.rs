use super::*;

const EXAMPLE: &str = include_str!("payment-plan.yaml");

#[test]
fn totals_preserve_daily_and_cumulative_rounding() {
    let result = payment_plan_estimate(EXAMPLE).unwrap();
    assert_eq!(result.total_paid, 10145.91);
    assert_eq!(result.estimated_gic, 145.91);
    assert_eq!(
        result
            .schedule
            .iter()
            .map(|row| row.gic_accrued)
            .collect::<Vec<_>>(),
        [2.51, 74.94, 48.93, 19.53]
    );
    assert_eq!(result.schedule.last().unwrap().closing_balance, 0.0);
}

#[test]
fn half_a_cent_rounds_up_before_the_final_payment() {
    let estimated = payment_plan_estimate(
        "amount_owed: 4000\ndue_date: 2026-01-05\nupfront: 350\nupfront_on: 2026-01-05\n\
         instalment: 4000\nfirst_instalment_on: 2026-01-06\nfrequency: weekly\n",
    )
    .unwrap();
    assert_eq!(estimated.total_paid, 4001.07);
    assert_eq!(estimated.schedule[1].gic_accrued, 0.0);
}

#[test]
fn context_rounding_can_leave_a_displayed_cent_at_clearing() {
    let input = "amount_owed: '1e25'\ndue_date: 2026-09-21\nupfront: 1\nupfront_on: 2026-09-21\n\
                 instalment: '8e25'\nfirst_instalment_on: 2026-10-03\n";
    let estimate = payment_plan_estimate(input).unwrap();
    assert_eq!(estimate.schedule.len(), 2);
    assert_eq!(estimate.total_paid, 1.0037686858510273e25);
    assert_eq!(estimate.schedule[1].closing_balance, -0.01);

    let input = "amount_owed: 18250.01\ndue_date: 2026-10-06\nupfront: 0.01\nupfront_on: 2026-10-06\n\
                 instalment: 20000\nfirst_instalment_on: 2026-10-07\n";
    let estimate = payment_plan_estimate(input).unwrap();
    assert_eq!(estimate.estimated_gic, 5.75);
    assert_eq!(estimate.total_paid, 18255.77);
    assert_eq!(estimate.schedule[1].closing_balance, -0.01);
}

#[test]
fn displayed_balance_can_exceed_payment_quantisation_precision() {
    let input = "amount_owed: '99970830428929641077329491.59'\ndue_date: 2026-01-02\n\
                 upfront: 0.07\nupfront_on: 2026-01-02\ninstalment: '99999999999999999999999999.99'\n\
                 first_instalment_on: 2026-01-03\n";
    let estimate = payment_plan_estimate(input).unwrap();
    assert_eq!(estimate.schedule.len(), 2);
    assert_eq!(estimate.schedule[0].closing_balance, 1e26);
    assert_eq!(estimate.schedule[1].closing_balance, 0.0);
}

#[test]
fn rounding_handles_ties_carries_and_leap_years() {
    let two = BigUint::from(2_u8);
    for (numerator, result) in [(0_u8, 0_u8), (3, 2), (5, 2), (7, 4)] {
        assert_eq!(round_decimal(numerator.into(), &two), BigUint::from(result));
    }
    let carry = BigUint::from(10_u8).pow(29);
    assert_eq!(rounded(&carry - 1_u8), carry);
    assert!(cents(&(BigUint::from(10_u8).pow(26) * 100_u8 * CENT_TICKS)).is_err());

    let table: GicTable = yaml_serde::from_str(
        "reviewed_until: 2028-12-31\nschedule:\n  - from: 2028-01-01\n    rate: 0.0732\n",
    )
    .unwrap();
    let day = "2028-02-29".parse().unwrap();
    assert_eq!(dollars(table.rate(day).unwrap(), SCALE), 0.0002);
    let earlier = "2027-12-31".parse().unwrap();
    assert_eq!(
        table.rate(earlier).unwrap_err(),
        "no rate effective on 2027-12-31"
    );
}

#[test]
fn reject_invalid_rates_and_handle_fortnightly_dates() {
    for (rate, error) in [
        ("-0.01", "invalid GIC rate"),
        ("1.0e-41", "exceeds decimal scale"),
    ] {
        let entry = format!("from: 2026-01-01\nrate: {rate}");
        assert!(
            yaml_serde::from_str::<GicRate>(&entry)
                .err()
                .unwrap()
                .to_string()
                .contains(error)
        );
    }
    let first = "2026-12-18".parse().unwrap();
    let next = "2027-01-01".parse::<Date>().unwrap();
    assert_eq!(
        Frequency::Fortnightly.instalment_on(first, 1).unwrap(),
        next
    );
    let last = "9999-12-31".parse().unwrap();
    assert_eq!(
        Frequency::Fortnightly.instalment_on(last, 1).unwrap_err(),
        "instalment date outside calendar"
    );
}

#[test]
fn year_end_uses_each_quarters_rate_before_rounding() {
    let input = "amount_owed: 10000\ndue_date: 2026-12-30\nupfront: 2000\nupfront_on: 2026-12-30\n\
                 instalment: 9000\nfirst_instalment_on: 2027-01-01\n";
    let estimate = payment_plan_estimate(input).unwrap();
    assert_eq!(estimate.total_paid, 10005.05);
    let crossing = "amount_owed: 1000\ndue_date: 2026-12-30\nupfront: 100\nupfront_on: 2026-12-30\n\
                    instalment: 2000\nfirst_instalment_on: 2027-01-04\n";
    let plan = payment_plan_estimate(crossing).unwrap();
    assert_eq!((plan.estimated_gic, plan.total_paid), (1.45, 1001.45));
}

#[test]
fn clearing_day_needs_no_rate_beyond_the_reviewed_period() {
    // Two days in December and all 90 days of the March quarter. Using the
    // rounded daily display rate instead of the annual rate loses a cent.
    let input = "amount_owed: 1200100\ndue_date: 2026-12-30\nupfront: 100\nupfront_on: 2026-12-30\n\
                 instalment: 2000000\nfirst_instalment_on: 2027-04-01\n";
    assert_eq!(
        payment_plan_estimate(input).unwrap().estimated_gic,
        36_597.65
    );
    let error = payment_plan_estimate(&input.replace("2027-04-01", "2027-04-02")).unwrap_err();
    assert!(error.contains("verified only to 2027-03-31"), "{error}");
}

#[test]
fn protects_the_first_payment_and_money_inputs() {
    for (old, new, expected) in [
        (
            "10000.00",
            "'1.00000000000000000000000000001'",
            "whole cents",
        ),
        ("10000.00", "0", "positive"),
        ("10000.00", "true", "whole cents"),
        ("10000.00", "'12e25'", "decimal cent precision"),
        ("2000.00", "10000", "whole amount"),
        (
            "due_date: 2026-09-21",
            "due_date: 2026-09-20",
            "business day",
        ),
        ("upfront_on: 2026-09-21", "upfront_on: 2026-09-20", "before"),
        ("2026-10-21", "2026-09-21", "must be after"),
    ] {
        let error = payment_plan_estimate(&EXAMPLE.replace(old, new)).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn weekly_flows_use_only_finite_disbursements_inside_the_window() {
    let input = "
window_start: 2026-09-22
weeks: 2
schedule:
  - {period_label: upfront, due_date: 2026-09-21, amount: 2000, gic_accrued: 2.51, closing_balance: 8002.51}
  - {period_label: next, due_date: 2026-09-29, amount: 123.45, gic_accrued: 0, closing_balance: 7879.06}
  - {period_label: correction, due_date: 2026-09-29, amount: -10, gic_accrued: 0, closing_balance: 7889.06}
  - {period_label: later, due_date: 2026-10-06, amount: 123.45, gic_accrued: 0, closing_balance: 7765.61}
";
    let flows = payment_plan_weekly_flows(input).unwrap();
    assert_eq!(flows.len(), 1);
    assert_eq!(flows[0].name, format!("{FLOW_NAME} next"));
    assert_eq!(flows[0].start_week, 2);
    assert_eq!(flows[0].amount, 123.45);
    assert_eq!(
        payment_plan_weekly_flows(&input.replace("amount: -10", "amount: .inf")).unwrap_err(),
        "payment plan amount must be finite"
    );
    // A window of no weeks would drop every payment without saying so.
    assert_eq!(
        payment_plan_weekly_flows(&input.replace("weeks: 2", "weeks: 0")).unwrap_err(),
        "weeks must be a whole number of weeks, 1 or more"
    );
}
