//! Check that independently requested schedules report the first imbalanced month.
use crate::{debt_from_config, revenue_from_config};

const MODEL: &str = include_str!("model.yaml");

#[test]
fn a_small_sale_lost_in_the_total_names_the_month() {
    let model = MODEL.replace("annual_revenue: 14400", "annual_revenue: 1.2e19").replace(
        "opex:",
        "  - name: Other\n    annual_revenue: 12\n    cogs_pct: 0\n    seasonality: [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]\nopex:",
    );
    assert_eq!(
        revenue_from_config(&model).unwrap_err(),
        "2026-07: revenue (difference 1)"
    );
}

#[test]
fn a_principal_payment_too_small_to_change_the_balance_names_the_month() {
    let model = MODEL
        .replace("opening_balance: 150", "opening_balance: 1e19")
        .replace("monthly_principal: 100", "monthly_principal: 1");
    assert_eq!(
        debt_from_config(&model).unwrap_err(),
        "2026-07: loan balance (difference -1)"
    );
}

#[test]
fn a_loan_lost_in_the_combined_balance_names_the_month() {
    let model = MODEL
        .replace("opening_balance: 150", "opening_balance: 1")
        .replace("opening_balance: 200", "opening_balance: 1e19")
        .replace("monthly_principal: 100", "monthly_principal: 0")
        .replace("annual_rate: 0.12", "annual_rate: 0");
    assert_eq!(
        debt_from_config(&model).unwrap_err(),
        "2026-07: ending_debt (difference 1)"
    );
}
