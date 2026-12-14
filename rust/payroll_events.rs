//! Produce payroll settlement events from monthly costs and a dated pay register.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, Days, Months, NaiveDate};
use serde::{Deserialize, Deserializer, Serialize, de::Error};

use crate::inputs::{date, magnitude, non_null, parse, parse_date};
use crate::monthly::month_start;
use crate::payroll_due::PayrollDueRules;
use crate::role_payments::{RolePayment, RolePayments, by_payday, reconcile};
use crate::settlement::{COMPONENTS, PayrollEvent};

const PAYDAY_COSTS: usize = 3;

/// The costs recognised in one payroll forecast month, in AUD.
#[derive(Debug, Deserialize, Serialize)]
pub struct PayrollMonth {
    pub source_period: String,
    pub gross_wages: f64,
    pub bonuses: f64,
    pub super_guarantee: f64,
    pub payroll_tax: f64,
    pub workers_comp: f64,
}

/// One source of PAYG withholding for all the supplied months.
pub enum Withholding<'a> {
    AverageRate(f64),
    Roles(&'a [RolePayment]),
}

struct Dates<'a, F> {
    due: &'a mut BTreeMap<String, F>,
    early: &'a BTreeMap<String, u64>,
}

impl<F: FnMut(NaiveDate) -> Result<NaiveDate, String>> Dates<'_, F> {
    fn append(
        &mut self,
        events: &mut Vec<PayrollEvent>,
        period: &str,
        day: NaiveDate,
        components: &[&str],
        amounts: &[f64],
    ) -> Result<(), String> {
        for (&component, &amount) in components.iter().zip(amounts) {
            if amount == 0.0 {
                continue;
            }
            let due = if component == "net_wages" {
                day
            } else {
                self.due.get_mut(component).expect("due rule checked")(day)?
            };
            let offset = self.early.get(component).copied().unwrap_or(0);
            let cash = due
                .checked_sub_days(Days::new(offset))
                .filter(|date| (1..=9999).contains(&date.year()))
                .ok_or("payroll cash date is outside years 1 to 9999")?;
            if !(1..=9999).contains(&due.year()) {
                return Err("payroll due date is outside years 1 to 9999".into());
            }
            let event = PayrollEvent {
                component: component.into(),
                source_period: period.into(),
                obligation_date: day,
                due_date: due,
                cash_date: cash,
                amount,
            };
            event.validate()?;
            events.push(event);
        }
        Ok(())
    }
}

fn declared_paydays(paydays: &[NaiveDate]) -> Result<BTreeSet<NaiveDate>, String> {
    let days: BTreeSet<_> = paydays.iter().copied().collect();
    if days.len() != paydays.len() {
        return Err("paydays are repeated".into());
    }
    if days.iter().any(|day| !(1..=9999).contains(&day.year())) {
        return Err("paydays must be in years 1 to 9999".into());
    }
    Ok(days)
}

fn by_month(
    months: &[NaiveDate],
    paydays: &BTreeSet<NaiveDate>,
) -> Result<BTreeMap<NaiveDate, Vec<NaiveDate>>, String> {
    let mut groups: BTreeMap<_, Vec<_>> = months.iter().map(|&month| (month, Vec::new())).collect();
    for &day in paydays {
        groups
            .get_mut(&day.with_day(1).expect("first day of month"))
            .ok_or_else(|| format!("payday {day} falls outside the payroll months"))?
            .push(day);
    }
    Ok(groups)
}

impl PayrollMonth {
    fn amounts(
        &self,
        rate: f64,
        roles: Option<&RolePayments>,
        days: &[NaiveDate],
    ) -> Result<[f64; COMPONENTS.len()], String> {
        let gross = self.gross_wages + self.bonuses;
        let (net, withholding) = if let Some(roles) = roles {
            let withheld = reconcile(
                roles,
                &self.source_period,
                self.gross_wages,
                self.bonuses,
                days,
            )?;
            (gross - withheld, withheld)
        } else {
            magnitude(gross, "gross wages and bonuses")?;
            let (net, tax) = (gross * (1.0 - rate), gross * rate);
            if gross != 0.0 && (net == 0.0 || (rate != 0.0 && tax == 0.0)) {
                return Err(
                    "gross wages are too small to split into net wages and withholding".into(),
                );
            }
            (net, tax)
        };
        Ok([
            net,
            withholding,
            self.super_guarantee,
            self.payroll_tax,
            self.workers_comp,
        ])
    }
}

fn payday_shares(
    costs: &[f64],
    count: usize,
    has_roles: bool,
) -> Result<[f64; PAYDAY_COSTS], String> {
    let mut shares = [0.0; PAYDAY_COSTS];
    let first = if has_roles { 2 } else { 0 };
    for (i, share) in shares.iter_mut().enumerate().skip(first) {
        let component = COMPONENTS[i];
        let amount = costs[i];
        magnitude(amount, component)?;
        *share = amount / count.max(1) as f64;
        if amount != 0.0 && *share == 0.0 {
            return Err(format!("{component} is too small to split across paydays"));
        }
    }
    Ok(shares)
}

fn month_events<F: FnMut(NaiveDate) -> Result<NaiveDate, String>>(
    events: &mut Vec<PayrollEvent>,
    row: &PayrollMonth,
    month: NaiveDate,
    days: &[NaiveDate],
    rate: f64,
    roles: Option<&RolePayments>,
    dates: &mut Dates<'_, F>,
) -> Result<(), String> {
    let amounts = row.amounts(rate, roles, days)?;
    for (&component, &amount) in COMPONENTS[1..].iter().zip(&amounts[1..]) {
        if amount != 0.0 && !dates.due.contains_key(component) {
            return Err(format!("{component} has costs but no due rule"));
        }
    }
    let (payday, monthly) = amounts.split_at(PAYDAY_COSTS);
    if days.is_empty() && payday.iter().any(|&amount| amount != 0.0) {
        return Err(format!(
            "{} has payroll costs but no payday",
            row.source_period
        ));
    }
    let mut at_payday = payday_shares(payday, days.len(), roles.is_some())?;
    for &day in days {
        if let Some(roles) = roles {
            let wages = roles
                .get(&day)
                .map(|pay| pay.amounts())
                .transpose()?
                .unwrap_or([0.0; 2]);
            at_payday[..2].copy_from_slice(&wages);
        }
        dates.append(
            events,
            &row.source_period,
            day,
            &COMPONENTS[..PAYDAY_COSTS],
            &at_payday,
        )?;
    }
    let end = month + Months::new(1) - Days::new(1);
    dates.append(
        events,
        &row.source_period,
        end,
        &COMPONENTS[PAYDAY_COSTS..],
        monthly,
    )
}

/// Generate events in payroll row order, with paydays sorted within each row.
/// Callers provide due rules for paid costs other than net wages, which fall
/// due on the payday. An optional offset moves a payment earlier by whole days.
pub fn settlement_events<F: FnMut(NaiveDate) -> Result<NaiveDate, String>>(
    payroll: &[PayrollMonth],
    paydays: &[NaiveDate],
    withholding: Withholding<'_>,
    due_rules: &mut BTreeMap<String, F>,
    pay_days_before_due: &BTreeMap<String, u64>,
) -> Result<Vec<PayrollEvent>, String> {
    if due_rules.contains_key("net_wages") {
        return Err("net_wages fall due on each payday, so due_rules cannot move them".into());
    }
    for component in due_rules.keys().chain(pay_days_before_due.keys()) {
        if !COMPONENTS.contains(&component.as_str()) {
            return Err(format!("unknown payroll component: {component}"));
        }
    }
    let paydays = declared_paydays(paydays)?;
    let months = payroll
        .iter()
        .map(|row| month_start(&row.source_period))
        .collect::<Result<Vec<_>, _>>()?;
    let groups = by_month(&months, &paydays)?;
    let (rate, roles) = match withholding {
        Withholding::AverageRate(rate) if (0.0..1.0).contains(&rate) => (rate, None),
        Withholding::AverageRate(_) => {
            return Err("payg_withholding_rate_assumption must be at least 0 and below 1".into());
        }
        Withholding::Roles(roles) => (0.0, Some(by_payday(roles, &paydays)?)),
    };
    let mut events = Vec::new();
    let mut dates = Dates {
        due: due_rules,
        early: pay_days_before_due,
    };
    for (row, month) in payroll.iter().zip(months) {
        month_events(
            &mut events,
            row,
            month,
            &groups[&month],
            rate,
            roles.as_ref(),
            &mut dates,
        )?;
    }
    Ok(events)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DueDate {
    component: String,
    #[serde(deserialize_with = "date")]
    obligation_date: NaiveDate,
    #[serde(deserialize_with = "date")]
    due_date: NaiveDate,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(deserialize_with = "non_null")]
    payroll: Vec<PayrollMonth>,
    #[serde(deserialize_with = "decode_paydays")]
    paydays: Vec<NaiveDate>,
    payg_withholding_rate_assumption: Option<f64>,
    role_withholding: Option<Vec<RolePayment>>,
    #[serde(default, deserialize_with = "non_null")]
    due_dates: Vec<DueDate>,
    #[serde(default)]
    due_rules: PayrollDueRules,
    #[serde(default, deserialize_with = "non_null")]
    pay_days_before_due: BTreeMap<String, u64>,
}

fn decode_paydays<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<NaiveDate>, D::Error> {
    let days: Vec<String> = non_null(input)?;
    days.iter()
        .map(|day| parse_date(day).map_err(D::Error::custom))
        .collect()
}

fn collect_due_dates(
    due_dates: Vec<DueDate>,
    policies: &PayrollDueRules,
) -> Result<BTreeMap<String, BTreeMap<NaiveDate, NaiveDate>>, String> {
    let mut dates: BTreeMap<String, BTreeMap<NaiveDate, NaiveDate>> = BTreeMap::new();
    for row in due_dates {
        let component = row.component;
        let previous = dates
            .entry(component.clone())
            .or_default()
            .insert(row.obligation_date, row.due_date);
        if previous.is_some() {
            return Err(format!(
                "due_dates repeats {component} on {}",
                row.obligation_date
            ));
        }
    }
    for component in policies.components() {
        dates.entry(component.into()).or_default();
    }
    Ok(dates)
}

/// Generate forecast events using supplied dates and optional due-date rules.
/// A supplied due date takes precedence for its component and obligation date.
pub fn settlement_events_from_config(config: &str) -> Result<Vec<PayrollEvent>, String> {
    let input: Input = parse(config)?;
    let policies = &input.due_rules;
    let withholding = match (
        input.payg_withholding_rate_assumption,
        input.role_withholding.as_deref(),
    ) {
        (Some(rate), None) => Withholding::AverageRate(rate),
        (None, Some(roles)) => Withholding::Roles(roles),
        _ => return Err("choose either the average-rate assumption or role_withholding".into()),
    };
    let dates = collect_due_dates(input.due_dates, policies)?;
    let mut rules = dates
        .iter()
        .map(|(component, days)| {
            let rule = move |day| {
                if let Some(&due) = days.get(&day) {
                    Ok(due)
                } else {
                    policies
                        .due_date(component, day)?
                        .ok_or_else(|| format!("missing due date for {component} on {day}"))
                }
            };
            (component.clone(), rule)
        })
        .collect();
    settlement_events(
        &input.payroll,
        &input.paydays,
        withholding,
        &mut rules,
        &input.pay_days_before_due,
    )
}
