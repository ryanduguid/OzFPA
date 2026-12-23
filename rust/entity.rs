//! Validate the monthly model before calculating any periods.

use std::collections::{BTreeMap, BTreeSet};

use caseless::default_case_fold_str;
use jiff::{ToSpan, civil::Date};
use serde::{Deserialize, Serialize};

use crate::capital::WorkingCapital;
use crate::inputs::{magnitude, name, non_null};
use crate::monthly::{month_start, ordinal};
use crate::score::sum;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entity {
    pub name: String,
    start_month: String,
    #[serde(default = "year")]
    pub horizon_months: usize,
    pub tax_rate: f64,
    #[serde(default)]
    pub da_monthly: f64,
    #[serde(default)]
    pub capex_monthly: f64,
    pub channels: Vec<Channel>,
    #[serde(default, deserialize_with = "non_null")]
    pub opex: Vec<Expense>,
    #[serde(default, deserialize_with = "non_null")]
    pub debt: Vec<Debt>,
    pub working_capital: WorkingCapital,
    #[serde(default, deserialize_with = "non_null")]
    pub opening_balances: Opening,
    pub income_tax: Option<IncomeTax>,
}

pub(crate) fn year() -> usize {
    12
}

/// Revenue and seasonal assumptions for one forecast channel.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Channel {
    pub name: String,
    pub annual_revenue: f64,
    #[serde(default)]
    pub growth_rate: f64,
    pub seasonality: [f64; 12],
    pub cogs_pct: f64,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExpenseKind {
    Fixed,
    Variable,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Expense {
    pub name: String,
    pub kind: ExpenseKind,
    #[serde(default)]
    pub monthly_amount: f64,
    #[serde(default)]
    pub pct_of_revenue: f64,
    #[serde(default)]
    pub escalation_rate: f64,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DebtKind {
    TermLoan,
    Loc,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Debt {
    name: String,
    pub kind: DebtKind,
    #[serde(rename = "opening_balance")]
    pub balance: f64,
    pub annual_rate: f64,
    #[serde(default)]
    pub monthly_principal: f64,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Opening {
    pub cash: f64,
    pub ar: f64,
    pub ap: f64,
    pub inventory: f64,
    pub nol: f64,
    pub fixed_assets: f64,
    pub income_tax_payable: f64,
    pub gst_payable: f64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IncomeTax {
    pub forecast_losses_deductible: Option<bool>,
    #[serde(default, deserialize_with = "non_null")]
    pub payments: BTreeMap<String, f64>,
}

pub(crate) fn finite(value: f64, label: &str) -> Result<(), String> {
    if !value.is_finite() {
        return Err(format!("{label} must be finite"));
    }
    Ok(())
}

pub(crate) fn fraction(value: f64, label: &str) -> Result<(), String> {
    if !(0.0..=1.0).contains(&value) {
        return Err(format!("{label} must be between zero and one"));
    }
    Ok(())
}

fn add_name(seen: &mut BTreeSet<String>, raw: &mut String, group: &str) -> Result<(), String> {
    let clean = name(raw)?;
    if clean.len() != raw.len() {
        *raw = clean.to_owned();
    }
    let key = default_case_fold_str(raw);
    if group != "debt" && key == "total" {
        return Err(format!("total is reserved in {group}"));
    }
    if !seen.insert(key) {
        return Err(format!("duplicate {group} name {raw}"));
    }
    Ok(())
}

impl Channel {
    pub(crate) fn validate_rates(&self) -> Result<(), String> {
        magnitude(self.annual_revenue, "annual_revenue")?;
        fraction(self.cogs_pct, "cogs_pct")?;
        if !self.growth_rate.is_finite() || self.growth_rate <= -1.0 {
            return Err("growth_rate must be finite and greater than -1".into());
        }
        Ok(())
    }

    fn seasonality_total(&self) -> Result<f64, String> {
        self.validate_rates()?;
        let total = sum(self.seasonality);
        if !total.is_finite() || total <= 0.0 {
            return Err("seasonality needs a finite positive total".into());
        }
        for &weight in &self.seasonality {
            magnitude(weight, "seasonality")?;
        }
        Ok(total)
    }

    fn normalise(&mut self) -> Result<(), String> {
        let total = self.seasonality_total()?;
        for weight in &mut self.seasonality {
            *weight /= total;
        }
        Ok(())
    }
}

fn forecast_start(first: &str, count: usize) -> Result<Date, String> {
    if !(1..=120).contains(&count) {
        return Err("supply 1 to 120 months".into());
    }
    month_start(first)
}

pub(crate) fn periods(first: &str, count: usize) -> Result<(usize, Vec<String>), String> {
    calendar(forecast_start(first, count)?, count)
}

fn calendar(start: Date, count: usize) -> Result<(usize, Vec<String>), String> {
    let mut months = Vec::with_capacity(count);
    for offset in 0..count {
        let day = start
            .checked_add((offset as i64).months())
            .map_err(|_| "forecast extends past 9999-12")?;
        if day.year() > 9999 {
            return Err("forecast extends past 9999-12".into());
        }
        months.push(format!("{:04}-{:02}", day.year(), day.month()));
    }
    Ok(((start.month() - 1) as usize, months))
}

impl Entity {
    fn start(&self) -> Result<Date, String> {
        if self.channels.is_empty() {
            return Err("supply at least one channel".into());
        }
        forecast_start(&self.start_month, self.horizon_months)
    }

    pub(crate) fn validate_for_supplied_rows(&mut self) -> Result<(), String> {
        self.validate(self.start()?, |channel| {
            channel.seasonality_total().map(|_| ())
        })
    }

    pub fn prepare(&mut self) -> Result<(usize, Vec<String>), String> {
        self.check(Channel::normalise)
    }

    pub(crate) fn check_assumptions(&mut self) -> Result<(usize, Vec<String>), String> {
        self.check(|channel| channel.seasonality_total().map(|_| ()))
    }

    fn check(
        &mut self,
        seasonality: impl Fn(&mut Channel) -> Result<(), String>,
    ) -> Result<(usize, Vec<String>), String> {
        let start = self.start()?;
        let periods = calendar(start, self.horizon_months)?;
        self.validate(start, seasonality)?;
        Ok(periods)
    }

    fn validate(
        &mut self,
        start: Date,
        seasonality: impl Fn(&mut Channel) -> Result<(), String>,
    ) -> Result<(), String> {
        self.check_opening()?;
        self.check_tax(start)?;
        self.working_capital.validate(self.opening_balances.ar)?;
        magnitude(self.da_monthly, "da_monthly")?;
        magnitude(self.capex_monthly, "capex_monthly")?;
        self.check_lines(seasonality)
    }

    fn check_lines(
        &mut self,
        seasonality: impl Fn(&mut Channel) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut seen = BTreeSet::new();
        for channel in &mut self.channels {
            add_name(&mut seen, &mut channel.name, "channel")?;
            seasonality(channel)?;
        }
        seen.clear();
        for line in &mut self.opex {
            add_name(&mut seen, &mut line.name, "opex")?;
            magnitude(line.monthly_amount, "monthly_amount")?;
            magnitude(line.pct_of_revenue, "pct_of_revenue")?;
            finite(line.escalation_rate, "escalation_rate")?;
            if line.escalation_rate <= -1.0 {
                return Err("escalation_rate must be greater than -1".into());
            }
            if matches!(line.kind, ExpenseKind::Variable) && line.escalation_rate != 0.0 {
                return Err("escalation_rate applies only to fixed opex lines".into());
            }
        }
        seen.clear();
        for loan in &mut self.debt {
            add_name(&mut seen, &mut loan.name, "debt")?;
            magnitude(loan.balance, "opening_balance")?;
            magnitude(loan.annual_rate, "annual_rate")?;
            magnitude(loan.monthly_principal, "monthly_principal")?;
        }
        Ok(())
    }

    fn check_opening(&self) -> Result<(), String> {
        let opening = &self.opening_balances;
        finite(opening.cash, "cash")?;
        finite(opening.ar, "ar")?;
        finite(opening.ap, "ap")?;
        finite(opening.inventory, "inventory")?;
        finite(opening.income_tax_payable, "income_tax_payable")?;
        finite(opening.gst_payable, "gst_payable")?;
        magnitude(opening.fixed_assets, "fixed_assets")?;
        magnitude(opening.nol, "nol")
    }

    fn check_tax(&self, start: Date) -> Result<(), String> {
        fraction(self.tax_rate, "tax_rate")?;
        if let Some(tax) = &self.income_tax {
            if start.month() != 7 {
                return Err("income_tax requires a July start".into());
            }
            for (month, amount) in &tax.payments {
                if !month_start(month).is_ok_and(|day| {
                    (0..self.horizon_months as i32).contains(&(ordinal(day) - ordinal(start)))
                }) {
                    return Err(format!("tax payment outside forecast: {month}"));
                }
                finite(*amount, "income_tax payment")?;
            }
        } else if self.opening_balances.income_tax_payable != 0.0 {
            return Err("income_tax_payable needs income_tax".into());
        }
        Ok(())
    }
}
