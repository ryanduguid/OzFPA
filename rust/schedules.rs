//! Build the monthly drivers once, keeping each schedule only when requested.

use std::collections::BTreeMap;

use serde::Serialize;
use yaml_serde::Value;

use crate::MonthlyTable;
use crate::capital::{Balances, Movement, check_gap};
use crate::entity::{DebtKind, Entity, ExpenseKind, finite};
use crate::inputs::parse;
use crate::score::forecast_sum;

pub(crate) type Row = BTreeMap<String, Value>;

pub(crate) fn numbers<'a>(values: impl IntoIterator<Item = (&'a str, f64)>) -> Result<Row, String> {
    values
        .into_iter()
        .map(|(line, value)| {
            finite(value, line)?;
            Ok((line.to_owned(), Value::from(value)))
        })
        .collect()
}

/// The five component tables for one entity. Each table uses YYYY-MM row keys.
#[derive(Debug, Default, Serialize)]
pub struct Schedules {
    pub revenue: MonthlyTable,
    pub cogs: MonthlyTable,
    pub opex: MonthlyTable,
    pub debt: MonthlyTable,
    pub working_capital: MonthlyTable,
}

pub(crate) struct Month {
    pub revenue: f64,
    pub cogs: f64,
    pub opex: f64,
    pub interest: f64,
    pub principal: f64,
    pub ending_debt: f64,
    pub wc: Movement,
}

pub(crate) struct Projection {
    pub cfg: Entity,
    pub months: Vec<String>,
    start: usize,
    revenue: Vec<f64>,
    cogs: Vec<f64>,
    opex: Vec<f64>,
}

impl Projection {
    pub fn new(mut cfg: Entity) -> Result<Self, String> {
        let (start, months) = cfg.prepare()?;
        Ok(Self {
            revenue: Vec::with_capacity(cfg.channels.len()),
            cogs: Vec::with_capacity(cfg.channels.len()),
            opex: Vec::with_capacity(cfg.opex.len()),
            cfg,
            months,
            start,
        })
    }

    fn total(&self, values: &[f64], label: &str) -> Result<f64, String> {
        // A one-month Python table has contiguous rows. Otherwise the sum
        // strides across columns in input order, starting at positive zero.
        let total = if self.months.len() == 1 {
            0.0 + forecast_sum(values)
        } else {
            values.iter().fold(0.0, |total, x| total + x)
        };
        if values.len() > 1 {
            check_gap(values.iter().copied().chain([-total]), label)?;
        }
        Ok(total)
    }

    pub fn run(
        mut self,
        mut record: impl FnMut(&Self, usize, Month) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut balances = Balances::new(&self.cfg.opening_balances);
        let mut sales = Vec::with_capacity(self.months.len());
        let mut growth = vec![1.0; self.cfg.channels.len()];
        let mut service = Vec::with_capacity(self.cfg.debt.len());
        for i in 0..self.months.len() {
            let context = |e| format!("{}: {e}", self.months[i]);
            let calendar = (self.start + i) % 12;
            self.revenue.clear();
            self.cogs.clear();
            for (factor, channel) in growth.iter_mut().zip(&self.cfg.channels) {
                if i > 0 && i.is_multiple_of(12) {
                    *factor = (1.0 + channel.growth_rate).powf((i / 12) as f64);
                }
                let amount = channel.annual_revenue * channel.seasonality[calendar] * *factor;
                self.revenue.push(amount);
                self.cogs.push(channel.cogs_pct * amount);
            }
            let revenue = self.total(&self.revenue, "revenue").map_err(context)?;
            let cogs = self.total(&self.cogs, "cogs").map_err(context)?;
            sales.push(revenue);
            self.opex.clear();
            self.opex
                .extend(self.cfg.opex.iter().map(|line| match line.kind {
                    ExpenseKind::Fixed => line.monthly_amount,
                    ExpenseKind::Variable => revenue * line.pct_of_revenue,
                }));
            service.clear();
            for loan in &mut self.cfg.debt {
                let opening = loan.balance;
                let interest = opening * (loan.annual_rate / 12.0);
                let principal = match loan.kind {
                    DebtKind::TermLoan => loan.monthly_principal.min(opening),
                    DebtKind::Loc => 0.0,
                };
                loan.balance -= principal;
                check_gap([opening, -principal, -loan.balance], "loan balance").map_err(context)?;
                service.push([interest, principal, loan.balance]);
            }
            let debt_total = |index: usize, label| {
                let values = service.iter().map(|line| line[index]);
                let total = values.clone().fold(0.0, |a, b| a + b);
                check_gap(values.chain([-total]), label)
                    .map(|_| total)
                    .map_err(context)
            };
            let wc = balances
                .advance(&self.cfg.working_capital, &sales, cogs)
                .map_err(context)?;
            let month = Month {
                revenue,
                cogs,
                opex: self.total(&self.opex, "opex").map_err(context)?,
                interest: debt_total(0, "interest")?,
                principal: debt_total(1, "principal")?,
                ending_debt: debt_total(2, "ending_debt")?,
                wc,
            };
            record(&self, i, month).map_err(context)?;
        }
        Ok(())
    }
}

fn breakdown<'a>(
    names: impl Iterator<Item = &'a str>,
    amounts: &[f64],
    total: f64,
) -> Result<Row, String> {
    numbers(names.zip(amounts.iter().copied()).chain([("total", total)]))
}

/// Project revenue, cost of goods sold, operating expenses, debt and working
/// capital directly from the entity YAML. No income tax calculation is needed.
pub fn schedules_from_config(config: &str) -> Result<Schedules, String> {
    let mut tables = Schedules::default();
    Projection::new(parse(config)?)?.run(|p, i, m| {
        let key = &p.months[i];
        let channels = p.cfg.channels.iter().map(|c| c.name.as_str());
        tables.revenue.insert(
            key.clone(),
            breakdown(channels.clone(), &p.revenue, m.revenue)?,
        );
        tables
            .cogs
            .insert(key.clone(), breakdown(channels, &p.cogs, m.cogs)?);
        let expenses = p.cfg.opex.iter().map(|e| e.name.as_str());
        tables
            .opex
            .insert(key.clone(), breakdown(expenses, &p.opex, m.opex)?);
        tables.debt.insert(
            key.clone(),
            numbers([
                ("interest", m.interest),
                ("principal", m.principal),
                ("ending_debt", m.ending_debt),
            ])?,
        );
        let wc = m.wc;
        let mut row = numbers([
            ("ar", wc.ar),
            ("ap", wc.ap),
            ("inventory", wc.inventory),
            ("d_ar", wc.d_ar),
            ("d_ap", wc.d_ap),
            ("d_inventory", wc.d_inventory),
            ("wc_cash_impact", wc.impact()),
        ])?;
        if let Some(c) = wc
            .collections
            .filter(|_| p.cfg.working_capital.bad_debt_share > 0.0)
        {
            row.extend(numbers([
                ("receipts", c.receipts),
                ("bad_debts", c.bad_debts),
                ("write_offs", c.write_offs),
                ("gross_ar", c.gross_ar),
                ("allowance", c.allowance),
            ])?);
        }
        if let Some(purchases) = wc.purchases {
            row.insert("purchases".into(), Value::from(purchases));
        }
        tables.working_capital.insert(key.clone(), row);
        Ok(())
    })?;
    Ok(tables)
}
