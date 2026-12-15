//! Roll dated payroll obligations and payments into monthly liabilities.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use yaml_serde::Value;

use crate::MonthlyTable;
use crate::capital::check_gap;
use crate::entity::periods;
use crate::inputs::{Flow, date, horizon, magnitude, non_null, parse, window_week};
use crate::monthly::{month_start, ordinal};
use crate::schedules::Row;
use crate::score::sum;

pub(crate) const COMPONENTS: [&str; 5] = [
    "net_wages",
    "payg_withholding",
    "super_guarantee",
    "payroll_tax",
    "workers_comp",
];
type Amounts = [f64; COMPONENTS.len()];

/// A non-negative payroll cost with separate obligation, due and payment dates.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PayrollEvent {
    pub component: String,
    pub source_period: String,
    #[serde(deserialize_with = "date")]
    pub obligation_date: NaiveDate,
    #[serde(deserialize_with = "date")]
    pub due_date: NaiveDate,
    #[serde(deserialize_with = "date")]
    pub cash_date: NaiveDate,
    pub amount: f64,
}

impl PayrollEvent {
    pub(crate) fn validate(&self) -> Result<usize, String> {
        let component = COMPONENTS
            .iter()
            .position(|&c| c == self.component)
            .ok_or_else(|| format!("unknown payroll component {}", self.component))?;
        month_start(&self.source_period)?;
        magnitude(self.amount, &self.component)?;
        if self.due_date < self.obligation_date || self.cash_date < self.obligation_date {
            return Err("payroll cannot fall due or be paid before the obligation".into());
        }
        Ok(component)
    }
}

#[derive(Default)]
struct Entries {
    obligations: Vec<f64>,
    cash: Vec<f64>,
}

#[derive(Default)]
pub(crate) struct Payroll {
    obligations: Amounts,
    cash: Amounts,
    closing: Amounts,
}

pub(crate) fn grouped(a: Amounts, opening: bool) -> Result<[f64; 3], String> {
    // Python sums opening scalars with compensation and adds closing series in order.
    let parts = [a[0], a[3], a[4]];
    let other = if opening {
        sum(parts)
    } else {
        parts.into_iter().sum()
    };
    check_gap(parts.into_iter().chain([-other]), "other payroll liability")?;
    Ok([a[1], a[2], other])
}

impl Payroll {
    pub fn cost(&self) -> f64 {
        self.obligations.iter().sum()
    }

    pub fn paid(&self) -> f64 {
        self.cash.iter().sum()
    }

    pub fn liabilities(&self) -> Result<[f64; 3], String> {
        check_gap(
            self.obligations.into_iter().chain([-self.cost()]),
            "total payroll obligations",
        )?;
        grouped(self.closing, false)
    }

    fn row(&self) -> Row {
        let mut row = Row::new();
        for (i, name) in COMPONENTS.iter().enumerate() {
            for (line, values) in [
                ("obligations", &self.obligations),
                ("cash", &self.cash),
                ("closing", &self.closing),
            ] {
                row.insert(format!("{name}_{line}"), Value::from(values[i]));
            }
        }
        row.insert("total_cash".into(), Value::from(self.paid()));
        row
    }
}

fn settle_month(
    key: &str,
    group: [Entries; 5],
    closing: &mut Amounts,
    residual: &mut Amounts,
) -> Result<Payroll, String> {
    let mut pay = Payroll::default();
    for (k, amounts) in group.into_iter().enumerate() {
        let context = |e| format!("{key} {}: {e}", COMPONENTS[k]);
        let (due, due_gap) = total(amounts.obligations, "payroll obligations").map_err(context)?;
        let (paid, paid_gap) = total(amounts.cash, "payroll payments").map_err(context)?;
        let end = closing[k] + (due - paid);
        residual[k] = check_gap(
            [
                closing[k],
                due,
                -paid,
                -end,
                residual[k],
                due_gap,
                -paid_gap,
            ],
            "closing payroll liability",
        )
        .map_err(context)?;
        closing[k] = end;
        pay.obligations[k] = due;
        pay.cash[k] = paid;
    }
    pay.closing = *closing;
    check_gap(
        pay.cash.into_iter().chain([-pay.paid()]),
        "total payroll payments",
    )?;
    Ok(pay)
}

pub(crate) fn settle(
    events: &[PayrollEvent],
    months: &[String],
) -> Result<(Amounts, Vec<Payroll>), String> {
    let first = ordinal(month_start(&months[0])?);
    let mut entries = Vec::<[Entries; 5]>::new();
    entries.resize_with(months.len(), Default::default);
    let mut outstanding: [Vec<f64>; 5] = Default::default();
    for event in events {
        let k = event.validate()?;
        // Only events unpaid at the start open a liability. Subtracting
        // two lifetime totals can erase a small amount still owed.
        let accrued = ordinal(event.obligation_date) - first;
        let paid = ordinal(event.cash_date) - first;
        if paid < 0 {
            continue;
        }
        if accrued < 0 {
            outstanding[k].push(event.amount);
        } else if let Some(row) = entries.get_mut(accrued as usize) {
            row[k].obligations.push(event.amount);
        }
        if let Some(row) = entries.get_mut(paid as usize) {
            row[k].cash.push(event.amount);
        }
    }
    let mut opening = [0.0; 5];
    let mut residual = [0.0; 5];
    for (k, amounts) in outstanding.into_iter().enumerate() {
        (opening[k], residual[k]) = total(amounts, "opening payroll liability")?;
    }
    let mut closing = opening;
    let mut result = Vec::with_capacity(months.len());
    for (key, group) in months.iter().zip(entries) {
        result.push(settle_month(key, group, &mut closing, &mut residual)?);
    }
    Ok((opening, result))
}

fn total(amounts: Vec<f64>, label: &str) -> Result<(f64, f64), String> {
    let total = sum(amounts.iter().copied());
    let gap = check_gap(amounts.into_iter().chain([-total]), label)?;
    Ok((total, gap))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    start_month: String,
    horizon_months: usize,
    #[serde(deserialize_with = "non_null")]
    payroll: Vec<PayrollEvent>,
}

/// Aggregate dated settlement events, including opening obligations and
/// payments beyond the forecast. The caller supplies the dates for each event.
pub fn monthly_settlement(config: &str) -> Result<MonthlyTable, String> {
    let input: Input = parse(config)?;
    let (_, months) = periods(&input.start_month, input.horizon_months)?;
    let (_, pay) = settle(&input.payroll, &months)?;
    Ok(months
        .into_iter()
        .zip(pay.iter().map(Payroll::row))
        .collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WeeklyInput {
    #[serde(deserialize_with = "date")]
    window_start: NaiveDate,
    #[serde(default = "horizon")]
    weeks: usize,
    #[serde(deserialize_with = "non_null")]
    payroll: Vec<PayrollEvent>,
}

/// Allocate each payroll payment to the week holding its cash date. Keep the
/// input order and omit payments outside the window.
pub fn settlement_weekly_flows(config: &str) -> Result<Vec<Flow>, String> {
    let input: WeeklyInput = parse(config)?;
    if input.weeks == 0 {
        return Err("weeks must be a whole number of weeks, 1 or more".into());
    }
    let mut flows = Vec::new();
    for event in input.payroll {
        event.validate()?;
        if let Some(week) = window_week(event.cash_date, input.window_start, input.weeks) {
            flows.push(Flow::once(
                format!("{} {}", event.component, event.source_period),
                event.amount,
                week,
            ));
        }
    }
    Ok(flows)
}
