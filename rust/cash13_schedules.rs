//! Turn dated obligations into one-off payments. Opening withholding stays separate.

use std::collections::{BTreeMap, HashSet};

use bigdecimal::{BigDecimal, Zero};
use chrono::{Datelike, Days, NaiveDate};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, IntoDeserializer},
};

use super::{Cash13TaxOptions, amount, decimal, two_places};
use crate::{
    Flow, PaydaySuperKind, PayrollHolidayCalendar,
    inputs::{Recurrence, calendar_dates, magnitude, name, parse_date, space, window_week},
    payday_super::{Terms, calendar},
    payroll_due::payday_terms,
    super_guarantee_due_date,
};

fn schedule_name<'de, D: Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    name(&String::deserialize(de)?)
        .map(str::to_owned)
        .map_err(D::Error::custom)
}

// Serde also accepts an externally tagged object for a unit variant.
fn choice<'de, T: Deserialize<'de>, D: Deserializer<'de>>(de: D) -> Result<T, D::Error> {
    T::deserialize(String::deserialize(de)?.into_deserializer())
}

fn day<'de, D: Deserializer<'de>>(de: D) -> Result<NaiveDate, D::Error> {
    parse_date(String::deserialize(de)?.trim_matches(space)).map_err(D::Error::custom)
}

fn end_day<'de, D: Deserializer<'de>>(de: D) -> Result<Option<NaiveDate>, D::Error> {
    Option::<String>::deserialize(de)?
        .map(|s| parse_date(s.trim_matches(space)))
        .transpose()
        .map_err(D::Error::custom)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Payroll {
    #[serde(deserialize_with = "schedule_name")]
    name: String,
    net_wages: f64,
    super_guarantee: f64,
    #[serde(default)]
    payg_withholding: f64,
    #[serde(deserialize_with = "choice")]
    cadence: Recurrence,
    #[serde(deserialize_with = "day")]
    first_payday: NaiveDate,
    #[serde(default, deserialize_with = "end_day")]
    end_date: Option<NaiveDate>,
    #[serde(default)]
    clearing_house_business_days: u32,
    #[serde(default, deserialize_with = "choice")]
    payday_super_kind: PaydaySuperKind,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Loan {
    #[serde(deserialize_with = "schedule_name")]
    name: String,
    amount: f64,
    #[serde(deserialize_with = "choice")]
    recurrence: Recurrence,
    #[serde(deserialize_with = "day")]
    first_payment_date: NaiveDate,
    #[serde(default, deserialize_with = "end_day")]
    end_date: Option<NaiveDate>,
}

#[derive(Debug, Serialize)]
pub struct LoanSummary {
    pub schedules: usize,
    pub count: usize,
    pub total: f64,
}

#[derive(Debug, Serialize)]
pub struct BreachRisk {
    pub schedule: String,
    pub payday: NaiveDate,
    pub due_date: NaiveDate,
    pub expected_receipt_date: NaiveDate,
}

#[derive(Debug, Serialize)]
pub struct PayrollSummary {
    pub schedules: usize,
    pub events: usize,
    pub net_wages_total: f64,
    pub super_guarantee_total: f64,
    pub payg_withholding_total: f64,
    pub statutory_breach_risk: bool,
    pub breach_risk_events: Vec<BreachRisk>,
}

// Jump to the window even when a schedule has run for many years. The end date is inclusive.
fn dates(
    first: NaiveDate,
    cadence: &Recurrence,
    lower: NaiveDate,
    end: NaiveDate,
    until: Option<NaiveDate>,
) -> Result<Vec<NaiveDate>, String> {
    if until.is_some_and(|date| date < first) {
        return Err("end_date must be on or after the first payment".into());
    }
    let inside = |date: &NaiveDate| *date < end && until.is_none_or(|last| *date <= last);
    match cadence {
        Recurrence::Monthly | Recurrence::Quarterly => {
            let months = if *cadence == Recurrence::Monthly {
                1
            } else {
                3
            };
            Ok(calendar_dates(first, lower, months)
                .take_while(inside)
                .collect())
        }
        Recurrence::Weekly | Recurrence::Biweekly => {
            let step = if *cadence == Recurrence::Weekly {
                7
            } else {
                14
            };
            let n = (lower - first).num_days().max(0) as u64;
            let from = first.checked_add_days(Days::new(n.div_ceil(step) * step));
            Ok(
                std::iter::successors(from, |d| d.checked_add_days(Days::new(step)))
                    .take_while(inside)
                    .collect(),
            )
        }
        Recurrence::Once => Err("a schedule needs a recurring cadence".into()),
    }
}

fn end(start: NaiveDate, weeks: usize) -> Result<NaiveDate, String> {
    start
        .checked_add_days(Days::new(7 * weeks as u64))
        .filter(|d| d.year() <= 9999)
        .ok_or_else(|| "forecast ends outside the calendar".into())
}

pub(super) fn loans(
    schedules: &[Loan],
    start: NaiveDate,
    weeks: usize,
    flows: &mut Vec<Flow>,
    assumptions: &mut Vec<String>,
) -> Result<LoanSummary, String> {
    let end = end(start, weeks)?;
    let mut seen = HashSet::new();
    let mut total = BigDecimal::zero();
    let before = flows.len();
    for loan in schedules {
        if !seen.insert(&loan.name) {
            return Err(format!("duplicate loan schedule name {:?}", loan.name));
        }
        if !loan.amount.is_finite() || loan.amount <= 0.0 {
            return Err("loan amount must be finite and positive".into());
        }
        for date in dates(
            loan.first_payment_date,
            &loan.recurrence,
            start,
            end,
            loan.end_date,
        )? {
            let week = window_week(date, start, weeks).expect("scheduled in window");
            flows.push(Flow::once(
                format!("{} ({date})", loan.name),
                loan.amount,
                week,
            ));
            total += decimal(loan.amount);
        }
    }
    let count = flows.len() - before;
    let summary = LoanSummary {
        schedules: schedules.len(),
        count,
        total: amount(&total, "loan repayments")?,
    };
    assumptions.push(format!(
        "Scheduled loan repayments ({} schedule(s), {count} payment(s) totalling {}) \
         are placed on their stated dates without public-holiday shifting; exclude only future scheduled loan \
         instalments from aged payables and retain any overdue pre-window instalments in aged payables.",
        schedules.len(), two_places(total)
    ));
    Ok(summary)
}

// A payday before opening can still have an in-window super cash date.
fn lookback(
    start: NaiveDate,
    initial: bool,
    cal: &PayrollHolidayCalendar,
) -> Result<NaiveDate, String> {
    let (transition, mut days) = payday_terms(initial);
    if initial && start < transition {
        return Ok(transition);
    }
    if !initial
        && start
            <= super_guarantee_due_date(transition.pred_opt().expect("reviewed transition"), cal)?
    {
        for date in calendar_dates(cal.reviewed_from, cal.reviewed_from, 3) {
            if super_guarantee_due_date(date, cal)? >= start {
                return Ok(date);
            }
        }
        return Err("super deadline outside the calendar".into());
    }
    let mut date = start;
    while days > 0 && date > transition {
        date = date.pred_opt().expect("after transition");
        if cal.is_business_day(date)? {
            days -= 1;
        }
    }
    Ok(date)
}

impl Payroll {
    fn validate(&self) -> Result<(), String> {
        magnitude(self.net_wages, "net_wages")?;
        magnitude(self.super_guarantee, "super_guarantee")?;
        magnitude(self.payg_withholding, "payg_withholding")?;
        if !matches!(
            self.cadence,
            Recurrence::Weekly | Recurrence::Biweekly | Recurrence::Monthly
        ) {
            return Err("payroll cadence must be weekly, biweekly or monthly".into());
        }
        if self.payday_super_kind == PaydaySuperKind::InitialContribution {
            let (from, _) = payday_terms(true);
            if self.first_payday < from {
                return Err(format!(
                    "initial_contribution Payday Super applies only from {from}"
                ));
            }
            if self.end_date != Some(self.first_payday) {
                return Err("initial_contribution schedules must cover a single payday (set end_date equal to first_payday)".into());
            }
        }
        Ok(())
    }
}

pub(super) fn payroll(
    schedules: &[Payroll],
    start: NaiveDate,
    weeks: usize,
    tax: &Cash13TaxOptions,
    flows: &mut Vec<Flow>,
    assumptions: &mut Vec<String>,
) -> Result<PayrollSummary, String> {
    let end = end(start, weeks)?;
    let cal = calendar(None)?;
    let mut seen = HashSet::new();
    let mut by_due = BTreeMap::<NaiveDate, BigDecimal>::new();
    let mut risks = Vec::new();
    let mut omitted = Vec::new();
    let mut wages = BigDecimal::zero();
    let mut super_total = BigDecimal::zero();
    let mut withheld = BigDecimal::zero();
    let mut events = 0;
    for schedule in schedules {
        let label = &schedule.name;
        if !seen.insert(label) {
            return Err(format!("duplicate payroll schedule name {label:?}"));
        }
        schedule.validate()?;
        let paydays = dates(
            schedule.first_payday,
            &schedule.cadence,
            start,
            end,
            schedule.end_date,
        )?;
        if schedule.net_wages > 0.0 {
            for &payday in &paydays {
                let week = window_week(payday, start, weeks).expect("scheduled in window");
                flows.push(Flow::once(
                    format!("{label} net wages ({payday})"),
                    schedule.net_wages,
                    week,
                ));
                wages += decimal(schedule.net_wages);
                events += 1;
            }
        }
        if schedule.super_guarantee > 0.0 {
            let kind = schedule.payday_super_kind;
            let lower = lookback(start, kind == PaydaySuperKind::InitialContribution, cal)?;
            if lower == cal.reviewed_from && schedule.first_payday < lower {
                omitted.push(label.as_str());
            }
            for payday in dates(
                schedule.first_payday,
                &schedule.cadence,
                lower,
                end,
                schedule.end_date,
            )? {
                let deadline =
                    Terms::scheduled(payday, kind, schedule.clearing_house_business_days)
                        .deadline(cal)?;
                let Some(week) = window_week(deadline.cash_initiation_date, start, weeks) else {
                    continue;
                };
                let due_date = deadline.due_date;
                if deadline.statutory_breach_risk {
                    risks.push(BreachRisk {
                        schedule: label.clone(),
                        payday,
                        due_date,
                        expected_receipt_date: deadline
                            .expected_receipt_date
                            .expect("scheduled contribution"),
                    });
                }
                flows.push(Flow::once(
                    format!("{label} super guarantee (payday {payday}, due {due_date})"),
                    schedule.super_guarantee,
                    week,
                ));
                super_total += decimal(schedule.super_guarantee);
                events += 1;
            }
        }
        if schedule.payg_withholding > 0.0 {
            let rule = tax.withholding_rule(
                "payroll schedules with payg_withholding > 0 require paygw_withholder ('small' or 'medium')",
            )?;
            rule.validate()?;
            for payday in paydays {
                let due = rule.due_date(payday)?;
                if (start..end).contains(&due) {
                    *by_due.entry(due).or_default() += decimal(schedule.payg_withholding);
                    events += 1;
                }
            }
        }
    }
    for (due, total) in by_due {
        let week = window_week(due, start, weeks).expect("due in window");
        flows.push(Flow::once(
            format!("PAYG withholding (due {due})"),
            amount(&total, "withholding due")?,
            week,
        ));
        withheld += total;
    }
    let summary = PayrollSummary {
        schedules: schedules.len(),
        events,
        net_wages_total: amount(&wages, "net wages")?,
        super_guarantee_total: amount(&super_total, "super guarantee")?,
        payg_withholding_total: amount(&withheld, "withholding")?,
        statutory_breach_risk: !risks.is_empty(),
        breach_risk_events: risks,
    };
    assumptions.push(format!(
        "Scheduled payroll ({} schedule(s)): net wages {}, \
         super guarantee {} (dated by statutory deadline and clearing-house lead days; \
         pre-window scheduled super contributions landing in the forecast window should not also appear in aged \
         payables) and post-opening PAYG withholding {} (grouped by statutory due date; \
         pre-window PAYGW stays in opening liabilities). Paydays are used as supplied without public-holiday shifting.",
        schedules.len(), two_places(wages), two_places(super_total), two_places(withheld)
    ));
    if summary.statutory_breach_risk {
        let affected = summary
            .breach_risk_events
            .iter()
            .map(|risk| {
                format!(
                    "{} payday {} (due {})",
                    risk.schedule, risk.payday, risk.due_date
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        assumptions.push(format!(
            "Statutory breach risk: clearing_house_business_days exceeds the available Payday Super period for \
             {affected}; cash initiation is floored at payday, so fund receipt is expected after the statutory due date."));
    }
    if !omitted.is_empty() {
        assumptions.push(format!(
            "Pre-review super omission: paydays before {} for {} fall outside the public_holidays.yaml review window and are excluded \
             even if quarterly super settles inside the forecast.",
            cal.reviewed_from, omitted.join(", ")
        ));
    }
    Ok(summary)
}
