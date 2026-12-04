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
}

#[test]
fn clearing_day_needs_no_rate_beyond_the_reviewed_period() {
    let input = "amount_owed: 10000\ndue_date: 2026-12-30\nupfront: 2000\nupfront_on: 2026-12-30\n\
                 instalment: 9000\nfirst_instalment_on: 2027-01-01\n";
    let estimate = payment_plan_estimate(input).unwrap();
    assert_eq!(estimate.total_paid, 10005.05);
    let error = payment_plan_estimate(&input.replace("9000", "3000")).unwrap_err();
    assert!(error.contains("verified only to 2026-12-31"), "{error}");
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
