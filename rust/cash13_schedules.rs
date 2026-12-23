//! Turn dated obligations into one-off payments. Opening withholding stays separate.

use std::collections::{BTreeMap, HashSet};

use bigdecimal::{BigDecimal, Zero};
use jiff::civil::Date;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, IntoDeserializer},
};

use super::{Cash13TaxOptions, amount, decimal, two_places};
use crate::{
    Flow, PaydaySuperKind,
    inputs::{Recurrence, calendar_dates, magnitude, name, parse_date, space, window_week},
    payday_super::{SuperCalendar, Terms, alternatives, calendar},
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

fn day<'de, D: Deserializer<'de>>(de: D) -> Result<Date, D::Error> {
    parse_date(String::deserialize(de)?.trim_matches(space)).map_err(D::Error::custom)
}

fn end_day<'de, D: Deserializer<'de>>(de: D) -> Result<Option<Date>, D::Error> {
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
    first_payday: Date,
    #[serde(default, deserialize_with = "end_day")]
    end_date: Option<Date>,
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
    first_payment_date: Date,
    #[serde(default, deserialize_with = "end_day")]
    end_date: Option<Date>,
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
    pub payday: Date,
    pub due_date: Date,
    pub expected_receipt_date: Date,
}

/// A super contribution whose due date the law does not settle. Cash is planned
/// for `due_date`, the earliest possible. When that cash date falls before
/// opening, the forecast leaves the amount out as already paid.
#[derive(Debug, Serialize)]
pub struct UnresolvedDueDate {
    pub schedule: String,
    pub payday: Date,
    pub amount: f64,
    pub due_date: Date,
    pub later_possible_due_dates: Vec<Date>,
    pub treated_as_paid_before_opening: bool,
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
    pub unresolved_due_dates: Vec<UnresolvedDueDate>,
}

// Jump to the window even when a schedule has run for many years. The end date is inclusive.
fn dates(
    first: Date,
    cadence: &Recurrence,
    lower: Date,
    end: Date,
    until: Option<Date>,
) -> Result<Vec<Date>, String> {
    if until.is_some_and(|date| date < first) {
        return Err("end_date must be on or after the first payment".into());
    }
    let inside = |date: &Date| *date < end && until.is_none_or(|last| *date <= last);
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
            let n = (lower - first).get_days().max(0) as u64;
            let from = i64::try_from(n.div_ceil(step) * step)
                .ok()
                .and_then(|d| crate::calendar::add_days(first, d));
            Ok(std::iter::successors(from, |d| {
                i64::try_from(step)
                    .ok()
                    .and_then(|s| crate::calendar::add_days(*d, s))
            })
            .take_while(inside)
            .collect())
        }
        Recurrence::Once => Err("a schedule needs a recurring cadence".into()),
    }
}

fn end(start: Date, weeks: usize) -> Result<Date, String> {
    i64::try_from(weeks)
        .ok()
        .and_then(|w| w.checked_mul(7))
        .and_then(|d| crate::calendar::add_days(start, d))
        .filter(|d| d.year() <= 9999)
        .ok_or_else(|| "forecast ends outside the calendar".into())
}

pub(super) fn loans(
    schedules: &[Loan],
    start: Date,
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
fn lookback(start: Date, initial: bool, cal: SuperCalendar<'_>) -> Result<Date, String> {
    let (transition, mut days) = payday_terms(initial);
    // The unresolved days might not count, so look back past all of them.
    days += cal.unresolved_days();
    let cal = cal.dates;
    if initial && start < transition {
        return Ok(transition);
    }
    if !initial
        && start
            <= super_guarantee_due_date(transition.yesterday().expect("reviewed transition"), cal)?
    {
        let mut dates = calendar_dates(cal.reviewed_from, cal.reviewed_from, 3);
        loop {
            let date = dates.next().ok_or("super deadline outside the calendar")?;
            if super_guarantee_due_date(date, cal)? >= start {
                return Ok(date);
            }
        }
    }
    let mut date = start;
    while days > 0 && date > transition {
        date = date.yesterday().expect("after transition");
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

struct PayrollState<'a> {
    start: Date,
    end: Date,
    weeks: usize,
    cal: SuperCalendar<'static>,
    flows: &'a mut Vec<Flow>,
    by_due: BTreeMap<Date, BigDecimal>,
    risks: Vec<BreachRisk>,
    unresolved: Vec<UnresolvedDueDate>,
    omitted: Vec<&'a str>,
    wages: BigDecimal,
    super_total: BigDecimal,
    events: usize,
}

impl<'a> PayrollState<'a> {
    fn add_super(&mut self, schedule: &'a Payroll) -> Result<(), String> {
        let kind = schedule.payday_super_kind;
        let lower = lookback(
            self.start,
            kind == PaydaySuperKind::InitialContribution,
            self.cal,
        )?;
        if lower == self.cal.dates.reviewed_from && schedule.first_payday < lower {
            self.omitted.push(schedule.name.as_str());
        }
        for payday in dates(
            schedule.first_payday,
            &schedule.cadence,
            lower,
            self.end,
            schedule.end_date,
        )? {
            let deadline = Terms::scheduled(payday, kind, schedule.clearing_house_business_days)
                .deadline(self.cal)?;
            let due_date = deadline.due_date;
            let cash_date = deadline.cash_initiation_date;
            let later = deadline.later_possible_due_dates;
            if cash_date < self.end && later.last().is_some_and(|last| *last >= self.start) {
                self.unresolved.push(UnresolvedDueDate {
                    schedule: schedule.name.clone(),
                    payday,
                    amount: schedule.super_guarantee,
                    due_date,
                    later_possible_due_dates: later,
                    treated_as_paid_before_opening: cash_date < self.start,
                });
            }
            let Some(week) = window_week(cash_date, self.start, self.weeks) else {
                continue;
            };
            if deadline.statutory_breach_risk {
                self.risks.push(BreachRisk {
                    schedule: schedule.name.clone(),
                    payday,
                    due_date,
                    expected_receipt_date: deadline
                        .expected_receipt_date
                        .expect("scheduled contribution"),
                });
            }
            self.flows.push(Flow::once(
                format!(
                    "{} super guarantee (payday {payday}, due {due_date})",
                    schedule.name
                ),
                schedule.super_guarantee,
                week,
            ));
            self.super_total += decimal(schedule.super_guarantee);
            self.events += 1;
        }
        Ok(())
    }

    fn add_schedule(
        &mut self,
        schedule: &'a Payroll,
        tax: &Cash13TaxOptions,
    ) -> Result<(), String> {
        let label = &schedule.name;
        schedule.validate()?;
        let paydays = dates(
            schedule.first_payday,
            &schedule.cadence,
            self.start,
            self.end,
            schedule.end_date,
        )?;
        if schedule.net_wages > 0.0 {
            for &payday in &paydays {
                let week =
                    window_week(payday, self.start, self.weeks).expect("scheduled in window");
                self.flows.push(Flow::once(
                    format!("{label} net wages ({payday})"),
                    schedule.net_wages,
                    week,
                ));
                self.wages += decimal(schedule.net_wages);
                self.events += 1;
            }
        }
        if schedule.super_guarantee > 0.0 {
            self.add_super(schedule)?;
        }
        if schedule.payg_withholding > 0.0 {
            let rule = tax.withholding_rule(
                "payroll schedules with payg_withholding > 0 require paygw_withholder ('small' or 'medium')",
            )?;
            rule.validate()?;
            for payday in paydays {
                let due = rule.due_date(payday)?;
                if (self.start..self.end).contains(&due) {
                    *self.by_due.entry(due).or_default() += decimal(schedule.payg_withholding);
                    self.events += 1;
                }
            }
        }
        Ok(())
    }
}

/// A sentence for each super payment left out as already paid, though the law
/// may give it a later due date.
pub(super) fn paid_before_opening_notes(
    unresolved: &[UnresolvedDueDate],
    start: Date,
) -> Vec<String> {
    unresolved
        .iter()
        .filter(|item| item.treated_as_paid_before_opening)
        .map(|item| {
            format!(
                "Super treated as paid before opening: {} payday {}, {} (due {}, possibly {}). \
                 This forecast leaves it out. If it is still unpaid on {start}, add it as a payment.",
                item.schedule,
                item.payday,
                two_places(decimal(item.amount)),
                item.due_date,
                alternatives(&item.later_possible_due_dates)
            )
        })
        .collect()
}

fn append_payroll_assumptions(
    summary: &PayrollSummary,
    wages: BigDecimal,
    super_total: BigDecimal,
    withheld: BigDecimal,
    omitted: &[&str],
    reviewed_from: Date,
    assumptions: &mut Vec<String>,
) {
    assumptions.push(format!(
        "Scheduled payroll ({} schedule(s)): net wages {}, \
         super guarantee {} (dated by statutory deadline and clearing-house lead days; \
         pre-window scheduled super contributions landing in the forecast window should not also appear in aged \
         payables) and post-opening PAYG withholding {} (grouped by statutory due date; \
         pre-window PAYGW stays in opening liabilities). Paydays are used as supplied without public-holiday shifting.",
        summary.schedules, two_places(wages), two_places(super_total), two_places(withheld)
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
             {affected}; cash initiation is floored at payday, so fund receipt is expected after the due date shown."));
    }
    let planned: Vec<_> = summary
        .unresolved_due_dates
        .iter()
        .filter(|item| !item.treated_as_paid_before_opening)
        .collect();
    if !planned.is_empty() {
        let affected = planned
            .iter()
            .map(|item| {
                format!(
                    "{} payday {} (due {}, possibly {})",
                    item.schedule,
                    item.payday,
                    item.due_date,
                    alternatives(&item.later_possible_due_dates)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        assumptions.push(format!(
            "Unresolved super due dates: the law does not settle whether every day counted is a business day, so \
             cash is planned for the earliest possible due date of {affected}."
        ));
    }
    if !omitted.is_empty() {
        assumptions.push(format!(
            "Pre-review super omission: paydays before {reviewed_from} for {} fall outside the public_holidays.yaml review window and are excluded \
             even if quarterly super settles inside the forecast.",
            omitted.join(", ")
        ));
    }
}

impl PayrollState<'_> {
    fn finish(
        self,
        schedule_count: usize,
        assumptions: &mut Vec<String>,
    ) -> Result<PayrollSummary, String> {
        let mut withheld = BigDecimal::zero();
        for (due, total) in self.by_due {
            let week = window_week(due, self.start, self.weeks).expect("due in window");
            self.flows.push(Flow::once(
                format!("PAYG withholding (due {due})"),
                amount(&total, "withholding due")?,
                week,
            ));
            withheld += total;
        }
        let summary = PayrollSummary {
            schedules: schedule_count,
            events: self.events,
            net_wages_total: amount(&self.wages, "net wages")?,
            super_guarantee_total: amount(&self.super_total, "super guarantee")?,
            payg_withholding_total: amount(&withheld, "withholding")?,
            statutory_breach_risk: !self.risks.is_empty(),
            breach_risk_events: self.risks,
            unresolved_due_dates: self.unresolved,
        };
        append_payroll_assumptions(
            &summary,
            self.wages,
            self.super_total,
            withheld,
            &self.omitted,
            self.cal.dates.reviewed_from,
            assumptions,
        );
        assumptions.extend(paid_before_opening_notes(
            &summary.unresolved_due_dates,
            self.start,
        ));
        Ok(summary)
    }
}

pub(super) fn payroll(
    schedules: &[Payroll],
    start: Date,
    weeks: usize,
    tax: &Cash13TaxOptions,
    flows: &mut Vec<Flow>,
    assumptions: &mut Vec<String>,
) -> Result<PayrollSummary, String> {
    let cal = calendar(None)?;
    let mut state = PayrollState {
        start,
        end: end(start, weeks)?,
        weeks,
        cal,
        flows,
        by_due: BTreeMap::new(),
        risks: Vec::new(),
        unresolved: Vec::new(),
        omitted: Vec::new(),
        wages: BigDecimal::zero(),
        super_total: BigDecimal::zero(),
        events: 0,
    };
    let mut seen = HashSet::new();
    for schedule in schedules {
        if !seen.insert(&schedule.name) {
            return Err(format!(
                "duplicate payroll schedule name {:?}",
                schedule.name
            ));
        }
        state.add_schedule(schedule, tax)?;
    }
    state.finish(schedules.len(), assumptions)
}
