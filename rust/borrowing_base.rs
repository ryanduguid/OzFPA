//! Asset-based borrowing-base revolver capacity for the 13-week cash forecast.
//!
//! Computes weekly eligible receivables (strictly younger than `max_ar_age_days`,
//! 90 days by default) and optional eligible inventory multiplied by their advance
//! rates less reserves, then caps weekly revolving credit availability at
//! `min(facility_limit, borrowing_base)` and flags any overadvance where drawn
//! debt exceeds the effective weekly borrowing limit.

use std::collections::{BTreeMap, HashSet};

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{Config, cent_round, inputs::spaced_date, next_drawn, weekly::totals};

/// Advance rates, ageing cutoff and reserves for an asset-based revolver.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BorrowingBaseConfig {
    pub ar_advance_rate: f64,
    pub max_ar_age_days: u32,
    pub inventory_advance_rate: f64,
    pub reserves: f64,
}

impl Default for BorrowingBaseConfig {
    fn default() -> Self {
        Self {
            ar_advance_rate: 0.85,
            max_ar_age_days: 90,
            inventory_advance_rate: 0.0,
            reserves: 0.0,
        }
    }
}

impl BorrowingBaseConfig {
    fn validate(&self) -> Result<(), String> {
        if !self.ar_advance_rate.is_finite()
            || self.ar_advance_rate <= 0.0
            || self.ar_advance_rate > 1.0
        {
            return Err("ar_advance_rate must be finite and in (0, 1]".into());
        }
        if self.max_ar_age_days < 1 {
            return Err("max_ar_age_days must be at least 1".into());
        }
        if !self.inventory_advance_rate.is_finite()
            || !(0.0..=1.0).contains(&self.inventory_advance_rate)
        {
            return Err("inventory_advance_rate must be finite and in [0, 1]".into());
        }
        if !self.reserves.is_finite() || self.reserves < 0.0 {
            return Err("reserves must be a finite non-negative number".into());
        }
        Ok(())
    }
}

/// One open or forecasted accounts-receivable invoice for borrowing-base ageing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReceivableItem {
    pub invoice: String,
    pub amount: f64,
    #[serde(deserialize_with = "spaced_date")]
    pub issued_on: Date,
    pub week: Option<usize>,
}

/// Weekly eligible receivables, borrowing base and effective facility limit.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BorrowingBaseWeek {
    pub week: usize,
    pub eligible_ar: f64,
    pub ineligible_ar: f64,
    pub borrowing_base: f64,
    pub effective_limit: f64,
}

/// Weekly forecast row with revolver availability capped by the borrowing base.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BorrowingBaseForecastWeek {
    pub week: usize,
    pub receipts: f64,
    pub disbursements: f64,
    pub facility_draws: f64,
    pub facility_repayments: f64,
    pub net_cash: f64,
    pub ending_cash: f64,
    pub drawn_balance: f64,
    pub eligible_ar: f64,
    pub ineligible_ar: f64,
    pub borrowing_base: f64,
    pub effective_limit: f64,
    pub overadvance: f64,
    pub overadvance_breach: bool,
    pub available_facility: f64,
    pub headroom: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_liquidity_breach: Option<bool>,
}

fn validate_receivables(receivables: &[ReceivableItem], weeks: usize) -> Result<(), String> {
    let mut seen = HashSet::with_capacity(receivables.len());
    for item in receivables {
        let id = item.invoice.trim();
        if id.is_empty() {
            return Err("every receivable row needs an invoice identifier".into());
        }
        if !seen.insert(id) {
            return Err("each invoice must appear once in receivables".into());
        }
        if !item.amount.is_finite() || item.amount <= 0.0 {
            return Err("each receivable amount must be a finite number above 0".into());
        }
        if let Some(week) = item.week
            && !(1..=weeks).contains(&week)
        {
            return Err(format!(
                "each receivable collection week must be a whole number from 1 to {weeks} or missing"
            ));
        }
    }
    Ok(())
}

fn checked_inventory(inventory: Option<&[f64]>, weeks: usize) -> Result<Vec<f64>, String> {
    let Some(values) = inventory else {
        return Ok(vec![0.0; weeks]);
    };
    if values.len() != weeks {
        return Err(format!(
            "inventory_by_week must have {weeks} values, got {}",
            values.len()
        ));
    }
    for (idx, &val) in values.iter().enumerate() {
        if !val.is_finite() || val < 0.0 {
            return Err(format!(
                "inventory_by_week[{}] must be a finite non-negative number",
                idx + 1
            ));
        }
    }
    Ok(values.to_vec())
}

/// Compute weekly eligible AR, ineligible AR, borrowing base and effective facility limit.
pub fn borrowing_base_schedule(
    cfg: &Config,
    receivables: &[ReceivableItem],
    base: &BorrowingBaseConfig,
    inventory_by_week: Option<&[f64]>,
) -> Result<Vec<BorrowingBaseWeek>, String> {
    cfg.validate()?;
    let start = cfg
        .window_start
        .ok_or("borrowing_base_schedule needs cfg.window_start to age receivables each week")?;
    base.validate()?;
    validate_receivables(receivables, cfg.weeks)?;
    let inventory = checked_inventory(inventory_by_week, cfg.weeks)?;
    let max_age = i64::from(base.max_ar_age_days);
    let mut rows = Vec::with_capacity(cfg.weeks);
    for week in 1..=cfg.weeks {
        // Count days, because the last weeks of a window can fall after 9999-12-31.
        let elapsed = 7 * week as i64 - 1;
        let (mut eligible, mut ineligible) = (0.0, 0.0);
        for item in receivables {
            let age = i64::from((start - item.issued_on).get_days()) + elapsed;
            if age < 0 || item.week.is_some_and(|w| w <= week) {
                continue;
            }
            if age < max_age {
                eligible += item.amount;
            } else {
                ineligible += item.amount;
            }
        }
        let bb = (eligible * base.ar_advance_rate
            + inventory[week - 1] * base.inventory_advance_rate
            - base.reserves)
            .max(0.0);
        let eff = cfg.facility_limit.map_or(bb, |limit| limit.min(bb));
        let amounts = [eligible, ineligible, bb, eff].map(cent_round);
        if !amounts.into_iter().all(f64::is_finite) {
            return Err(format!("non-finite borrowing base in week {week}"));
        }
        let [eligible_ar, ineligible_ar, borrowing_base, effective_limit] = amounts;
        rows.push(BorrowingBaseWeek {
            week,
            eligible_ar,
            ineligible_ar,
            borrowing_base,
            effective_limit,
        });
    }
    Ok(rows)
}

fn week_record(
    flows: (f64, f64, f64, f64),
    balance: f64,
    drawn: f64,
    sched: &BorrowingBaseWeek,
    covenant_floor: Option<f64>,
) -> Result<BorrowingBaseForecastWeek, String> {
    let (receipts, disbursements, facility_draws, facility_repayments) = flows;
    let eff = sched.effective_limit;
    let overadvance = cent_round((drawn - eff).max(0.0));
    let available = (eff - drawn).max(0.0);
    let headroom = balance + available;
    let net_cash = (receipts - disbursements) + (facility_draws - facility_repayments);
    let vals = [
        receipts,
        disbursements,
        facility_draws,
        facility_repayments,
        net_cash,
        balance,
        drawn,
        available,
        headroom,
    ];
    if !vals.into_iter().all(f64::is_finite) {
        return Err(format!("non-finite projection in week {}", sched.week));
    }
    Ok(BorrowingBaseForecastWeek {
        week: sched.week,
        receipts,
        disbursements,
        facility_draws,
        facility_repayments,
        net_cash,
        ending_cash: balance,
        drawn_balance: drawn,
        eligible_ar: sched.eligible_ar,
        ineligible_ar: sched.ineligible_ar,
        borrowing_base: sched.borrowing_base,
        effective_limit: eff,
        overadvance,
        overadvance_breach: overadvance > 0.0,
        available_facility: available,
        headroom,
        min_liquidity_breach: covenant_floor.map(|floor| cent_round(headroom) < floor),
    })
}

/// Project a weekly cash forecast with revolver availability capped by the borrowing base.
pub fn borrowing_base_forecast(
    cfg: &Config,
    receivables: &[ReceivableItem],
    base: &BorrowingBaseConfig,
    inventory_by_week: Option<&[f64]>,
) -> Result<Vec<BorrowingBaseForecastWeek>, String> {
    if cfg.facility_rate.is_some() {
        return Err("borrowing_base_forecast does not support facility_rate".to_string());
    }
    let schedule = borrowing_base_schedule(cfg, receivables, base, inventory_by_week)?;
    let none = BTreeMap::new();
    let receipts = totals(cfg, &cfg.receipts, &[], &[], &none)?;
    let disbursements = totals(cfg, &cfg.disbursements, &[], &[], &none)?;
    let sched_draws = totals(cfg, &cfg.facility_draws, &[], &[], &none)?;
    let sched_repay = totals(cfg, &cfg.facility_repayments, &[], &[], &none)?;
    let covenant_floor = cfg.min_liquidity.map(cent_round);
    let (mut balance, mut drawn) = (cfg.opening_cash, cfg.opening_drawn);
    let mut rows = Vec::with_capacity(cfg.weeks);
    for (i, sched) in schedule.iter().enumerate() {
        let delta = sched_draws[i] - sched_repay[i];
        balance += (receipts[i] - disbursements[i]) + delta;
        drawn = next_drawn(drawn + delta, sched.week)?;
        let (next_bal, next_dr, auto_d, auto_r) =
            cfg.apply_policy(balance, drawn, sched.effective_limit);
        balance = next_bal;
        drawn = next_dr;
        let flows = (
            receipts[i],
            disbursements[i],
            sched_draws[i] + auto_d,
            sched_repay[i] + auto_r,
        );
        rows.push(week_record(flows, balance, drawn, sched, covenant_floor)?);
    }
    Ok(rows)
}
