//! Accounts-payable early-payment discount evaluator for the 13-week cash forecast.
//!
//! Evaluates supplier prompt-payment terms (such as 2/10 net 30) by comparing
//! the implied annualised financing yield `d / (1 - d) * 365 / (net_days - discount_days)`
//! against the business's annual borrowing rate, and checking whether
//! accelerating each bill into its discount week keeps weekly cash and headroom
//! above configured floors.

use std::collections::HashSet;

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{
    Config, Week, cent_round,
    inputs::{Scenario, spaced_date},
};

/// One supplier bill offering an early-payment discount.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PayableBill {
    pub bill: String,
    pub payee: String,
    pub amount: f64,
    #[serde(deserialize_with = "spaced_date")]
    pub issued_on: Date,
    pub discount_rate: f64,
    pub discount_days: u32,
    pub net_days: u32,
}

/// Evaluated prompt-payment discount row ranked by net saving.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DiscountEvaluation {
    pub bill: String,
    pub payee: String,
    pub amount: f64,
    pub discount_due_on: Date,
    pub net_due_on: Date,
    pub discount_week: i64,
    pub net_week: i64,
    pub days_accelerated: u32,
    pub discount_amount: f64,
    pub net_payment: f64,
    pub implied_apr: f64,
    pub financing_cost: f64,
    pub net_saving: f64,
    pub liquidity_safe: bool,
    pub recommend: bool,
}

/// Exact implied annualised financing rate of an early-payment discount.
pub fn implied_annual_rate(
    discount_rate: f64,
    discount_days: u32,
    net_days: u32,
) -> Result<f64, String> {
    if !discount_rate.is_finite() || discount_rate <= 0.0 || discount_rate >= 1.0 {
        return Err("discount_rate must be strictly between 0 and 1".into());
    }
    if net_days <= discount_days {
        return Err("net_days must be a whole number strictly greater than discount_days".into());
    }
    Ok((discount_rate / (1.0 - discount_rate)) * (365.0 / f64::from(net_days - discount_days)))
}

fn validate_bills(bills: &[PayableBill]) -> Result<(), String> {
    let mut seen = HashSet::with_capacity(bills.len());
    for bill in bills {
        let id = bill.bill.trim();
        if id.is_empty() {
            return Err("every bill row needs a bill identifier".into());
        }
        if !seen.insert(id) {
            return Err("each bill must appear once".into());
        }
        if bill.payee.trim().is_empty() {
            return Err("every bill row needs a payee name".into());
        }
        if !bill.amount.is_finite() || bill.amount <= 0.0 {
            return Err("each bill amount must be a finite number above 0".into());
        }
        implied_annual_rate(bill.discount_rate, bill.discount_days, bill.net_days)?;
    }
    Ok(())
}

fn week_of(target: Date, start: Date) -> i64 {
    i64::from((target - start).get_days()).div_euclid(7) + 1
}

fn liquidity_floor(cfg: &Config, has_facility: bool) -> f64 {
    if has_facility {
        let auto_floor = if cfg.auto_draw {
            cfg.min_cash.unwrap_or(0.0)
        } else {
            0.0
        };
        cfg.headroom_buffer
            .max(cfg.min_liquidity.unwrap_or(0.0))
            .max(auto_floor)
    } else {
        cfg.min_cash
            .unwrap_or(0.0)
            .max(cfg.min_liquidity.unwrap_or(0.0))
    }
}

fn liquidity_safe(
    weekly: &[Week],
    cfg: &Config,
    discount_week: i64,
    net_week: i64,
    net_payment: f64,
    discount_amount: f64,
    amount: f64,
) -> Result<bool, String> {
    let weeks = i64::try_from(cfg.weeks).expect("validated weeks fits i64");
    if discount_week < 1 || discount_week > weeks {
        return Ok(false);
    }
    let start_idx = usize::try_from(discount_week - 1).expect("positive week");
    if !cfg.has_liquidity_policy() {
        return Ok(meets_floors(
            &weekly[start_idx..],
            cfg,
            net_week,
            net_payment,
            discount_amount,
        ));
    }
    // Moving a payment changes automatic draws, repayments and later interest.
    let mut payments: Vec<_> = weekly.iter().map(|w| w.disbursements).collect();
    if discount_week == net_week {
        payments[start_idx] -= discount_amount;
    } else {
        payments[start_idx] += net_payment;
        let due = usize::try_from(net_week - 1).expect("due week follows a valid discount week");
        if let Some(full_payment) = payments.get_mut(due) {
            *full_payment -= amount;
        }
    }
    let receipts = weekly.iter().map(|w| w.receipts).collect();
    let path = match cfg.path(cfg.opening_cash, receipts, payments) {
        Ok(path) => path,
        // Only a scheduled draw or repayment that no longer fits rules out this offer.
        Err(error)
            if error.starts_with("facility draws exceed facility_limit in week ")
                || error.starts_with("facility repayments exceed drawn balance in week ") =>
        {
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    // The projected balances already include the payment change.
    Ok(meets_floors(&path[start_idx..], cfg, net_week, 0.0, 0.0))
}

fn meets_floors(
    weekly: &[Week],
    cfg: &Config,
    net_week: i64,
    net_payment: f64,
    discount_amount: f64,
) -> bool {
    let has_facility = weekly.first().is_some_and(|w| w.headroom.is_some());
    let enforce_cash = has_facility && cfg.min_cash.is_some() && !cfg.auto_draw;
    let cash_floor = cent_round(cfg.min_cash.unwrap_or(0.0));
    let rounded_liq_floor = cent_round(liquidity_floor(cfg, has_facility));
    for row in weekly {
        let week_num = i64::try_from(row.week).expect("week fits i64");
        let delta = if week_num < net_week {
            -net_payment
        } else {
            discount_amount
        };
        let liq_val = if has_facility {
            row.headroom.expect("facility headroom present")
        } else {
            row.ending_cash
        };
        if cent_round(liq_val + delta) < rounded_liq_floor {
            return false;
        }
        if enforce_cash && cent_round(row.ending_cash + delta) < cash_floor {
            return false;
        }
    }
    true
}

fn round6(x: f64) -> f64 {
    (x * 1_000_000.0).round_ties_even() / 1_000_000.0
}

fn due_on(issued_on: Date, days: u32, field: &str) -> Result<Date, String> {
    crate::calendar::add_days(issued_on, i64::from(days)).ok_or_else(|| {
        format!("{field} date overflow: {days} days after {issued_on} is past 9999-12-31")
    })
}

fn evaluate_bill(
    bill: &PayableBill,
    start: Date,
    weekly: &[Week],
    cfg: &Config,
    annual_borrowing_rate: f64,
) -> Result<DiscountEvaluation, String> {
    let disc_due = due_on(bill.issued_on, bill.discount_days, "discount_due_on")?;
    let net_due = due_on(bill.issued_on, bill.net_days, "net_due_on")?;
    let disc_week = week_of(disc_due, start);
    let net_week = week_of(net_due, start);
    let days_acc = bill.net_days - bill.discount_days;
    let disc_amt = cent_round(bill.amount * bill.discount_rate);
    let net_pay = cent_round(bill.amount - disc_amt);
    let apr = implied_annual_rate(bill.discount_rate, bill.discount_days, bill.net_days)?;
    let fin_cost = cent_round(net_pay * annual_borrowing_rate * f64::from(days_acc) / 365.0);
    let saving = cent_round(disc_amt - fin_cost);
    let safe = liquidity_safe(
        weekly,
        cfg,
        disc_week,
        net_week,
        net_pay,
        disc_amt,
        bill.amount,
    )?;
    Ok(DiscountEvaluation {
        bill: bill.bill.clone(),
        payee: bill.payee.clone(),
        amount: bill.amount,
        discount_due_on: disc_due,
        net_due_on: net_due,
        discount_week: disc_week,
        net_week,
        days_accelerated: days_acc,
        discount_amount: disc_amt,
        net_payment: net_pay,
        implied_apr: round6(apr),
        financing_cost: fin_cost,
        net_saving: saving,
        liquidity_safe: safe,
        recommend: saving > 0.0 && apr > annual_borrowing_rate && safe,
    })
}

/// Rank supplier early-pay discounts by net savings and verify weekly liquidity headroom.
///
/// Each bill is evaluated independently (not cumulatively) and assumes its full
/// amount is already scheduled in `cfg.disbursements` at `net_week` when due
/// inside the forecast window.
pub fn evaluate_early_pay_discounts(
    cfg: &Config,
    bills: &[PayableBill],
    annual_borrowing_rate: f64,
) -> Result<Vec<DiscountEvaluation>, String> {
    cfg.validate()?;
    let start = cfg
        .window_start
        .ok_or("evaluate_early_pay_discounts needs cfg.window_start")?;
    if !annual_borrowing_rate.is_finite() || annual_borrowing_rate < 0.0 {
        return Err("annual_borrowing_rate must be a finite non-negative number".into());
    }
    validate_bills(bills)?;
    let weekly = cfg.project(&Scenario::default())?;
    let mut rows = Vec::with_capacity(bills.len());
    for bill in bills {
        rows.push(evaluate_bill(
            bill,
            start,
            &weekly,
            cfg,
            annual_borrowing_rate,
        )?);
    }
    rows.sort_by(|a, b| {
        b.net_saving
            .total_cmp(&a.net_saving)
            .then_with(|| a.bill.cmp(&b.bill))
    });
    Ok(rows)
}
