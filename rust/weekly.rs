//! Single weekly flows and scenarios for callers that need the adjusted inputs.
use std::collections::BTreeMap;

use bigdecimal::{BigDecimal, Zero};
use jiff::civil::Date;

use crate::entity::finite;
use crate::inputs::{Change, Scenario, magnitude, name, parse, validate_date, visit_flows};
use crate::python_text::float_text;
use crate::{Config, Flow};

pub(crate) fn decimal(value: f64) -> BigDecimal {
    float_text(value).parse().expect("finite decimal amount")
}

pub(crate) fn window(weeks: usize, start: Option<Date>) -> Result<(), String> {
    if !(1..=52).contains(&weeks) {
        return Err("weeks must be between 1 and 52".into());
    }
    if let Some(day) = start {
        validate_date(day)?;
    }
    Ok(())
}

/// Expand one flow into the weekly amounts for a 1 to 52 week forecast.
/// The first entry is week 1. Calendar recurrences need a window start.
pub fn expand_flow(
    flow: &Flow,
    weeks: usize,
    window_start: Option<Date>,
) -> Result<Vec<f64>, String> {
    window(weeks, window_start)?;
    let mut amounts = vec![0.0; weeks];
    flow.post(window_start, None, weeks, |week, amount| {
        amounts[week] += amount
    })?;
    Ok(amounts)
}

fn extra(weeks: usize, week: usize, amount: f64) -> Result<(), String> {
    magnitude(amount, "extra amount")?;
    if !(1..=weeks).contains(&week) {
        return Err(format!("extra week {week} outside forecast"));
    }
    Ok(())
}

pub(crate) fn totals(
    cfg: &Config,
    base: &[Flow],
    changes: &[Change],
    additions: &[Flow],
    extras: &BTreeMap<usize, f64>,
) -> Result<Vec<f64>, String> {
    let mut amounts = vec![0.0; cfg.weeks];
    // A split receipt must reach the same half-cent decision as a single one.
    let mut exact = (cfg.interest_policy() && base.len() + additions.len() + extras.len() > 1)
        .then(|| vec![BigDecimal::zero(); cfg.weeks]);
    let mut post = |week: usize, amount: f64| match &mut exact {
        Some(sums) => sums[week] += decimal(amount),
        None => amounts[week] += amount,
    };
    visit_flows(base, changes, additions, |flow, change| {
        flow.post(cfg.window_start, change, cfg.weeks, &mut post)
    })?;
    for (&week, &amount) in extras {
        extra(cfg.weeks, week, amount)?;
        post(week - 1, amount);
    }
    if let Some(sums) = exact {
        for (amount, sum) in amounts.iter_mut().zip(sums) {
            *amount = sum.to_string().parse().expect("decimal total");
        }
    }
    Ok(amounts)
}

fn adjusted_flows(
    cfg: &Config,
    base: &[Flow],
    changes: &[Change],
    additions: &[Flow],
    extras: &BTreeMap<usize, f64>,
    side: &str,
) -> Result<Vec<Flow>, String> {
    let mut flows = Vec::with_capacity(base.len() + additions.len() + extras.len());
    visit_flows(base, changes, additions, |flow, change| {
        flows.push(flow.changed(cfg.window_start, change)?);
        Ok(())
    })?;
    for (&week, &amount) in extras {
        extra(cfg.weeks, week, amount)?;
        let label = format!("extra {side} week {week}");
        flows.push(Flow::once(label, amount, week as u64));
    }
    Ok(flows)
}

/// Apply a single named YAML scenario to a weekly configuration.
/// The returned inputs retain delayed flows even beyond the forecast.
/// Changes affect every same-name flow on a side, including previous extras.
/// Neither a failed change nor a successful one alters the original.
///
/// ```
/// use au_fpa_pack::{apply_scenario, cash13_from_config, load_cash13_config};
///
/// let base = load_cash13_config("opening_cash: 100\nweeks: 2")?;
/// let late = apply_scenario(&base, "name: Late\nextra_payments: {2: 120}")?;
/// let forecast = cash13_from_config(&late, None)?;
/// assert_eq!(forecast.weekly[1].ending_cash, -20.0);
/// assert!(base.disbursements.is_empty());
/// # Ok::<(), String>(())
/// ```
pub fn apply_scenario(cfg: &Config, scenario: &str) -> Result<Config, String> {
    let case: Scenario = parse(scenario)?;
    adjusted(cfg, &case)
}

pub(crate) fn adjusted(cfg: &Config, case: &Scenario) -> Result<Config, String> {
    name(&case.name)?;
    cfg.validate()?;
    let opening_cash = case.opening_cash.unwrap_or(cfg.opening_cash);
    finite(cfg.opening_cash, "opening_cash")?;
    finite(opening_cash, "opening_cash")?;
    let receipts = adjusted_flows(
        cfg,
        &cfg.receipts,
        &case.receipts,
        &case.add_receipts,
        &case.extra_receipts,
        "receipt",
    )?;
    let disbursements = adjusted_flows(
        cfg,
        &cfg.disbursements,
        &case.disbursements,
        &case.add_disbursements,
        &case.extra_payments,
        "payment",
    )?;
    Ok(Config {
        opening_cash,
        weeks: cfg.weeks,
        receipts,
        disbursements,
        facility_limit: cfg.facility_limit,
        opening_drawn: cfg.opening_drawn,
        facility_rate: cfg.facility_rate,
        headroom_buffer: cfg.headroom_buffer,
        facility_draws: cfg.facility_draws.clone(),
        facility_repayments: cfg.facility_repayments.clone(),
        min_cash: cfg.min_cash,
        auto_draw: cfg.auto_draw,
        sweep_surplus: cfg.sweep_surplus,
        min_liquidity: cfg.min_liquidity,
        window_start: cfg.window_start,
        notes: cfg.notes.clone(),
    })
}

/// Check the weekly inputs without calculating a forecast.
/// A forecast can still reject an overflow when it adds the individual amounts.
pub fn load_cash13_config(config: &str) -> Result<Config, String> {
    let mut cfg: Config = parse(config)?;
    cfg.validate()?;
    finite(cfg.opening_cash, "opening_cash")?;
    for flow in cfg
        .receipts
        .iter_mut()
        .chain(&mut cfg.disbursements)
        .chain(&mut cfg.facility_draws)
        .chain(&mut cfg.facility_repayments)
    {
        flow.normalise(cfg.window_start)?;
    }
    Ok(cfg)
}
