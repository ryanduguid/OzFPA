//! Build the monthly drivers once, keeping each schedule only when requested.

use std::collections::BTreeMap;

use serde::Serialize;
use yaml_serde::Value;

use crate::MonthlyTable;
use crate::capital::{Balances, Movement, check_gap};
use crate::entity::{Debt, DebtKind, Entity, Expense, ExpenseKind, finite};
use crate::inputs::{parse, parse_mapping};
use crate::monthly::{months, number};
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

/// A validated monthly model. Each calculation starts with the original
/// balances, even after another calculation fails.
pub struct EntityConfig {
    cfg: Entity,
    months: Vec<String>,
    start: usize,
}

/// Load an entity from YAML, including the merge keys accepted by the workbook.
/// The configured forecast must fit within years 1 to 9999.
///
/// ```
/// # let yaml = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/rust/model.yaml"));
/// let model = au_fpa_pack::load_config(yaml)?;
/// let sales = model.revenue()?;
/// let costs = model.cogs(&sales)?;
/// let capital = model.working_capital(&sales, &costs)?;
/// assert_eq!(capital.len(), sales.len());
/// # Ok::<(), String>(())
/// ```
pub fn load_config(config: &str) -> Result<EntityConfig, String> {
    EntityConfig::new(parse_mapping(crate::assumptions::model_yaml(config)?)?)
}

pub(crate) struct Projection<'a> {
    pub cfg: &'a Entity,
    pub months: &'a [String],
    start: usize,
    revenue: Vec<f64>,
    cogs: Vec<f64>,
    opex: Vec<f64>,
}

impl EntityConfig {
    pub(crate) fn new(mut cfg: Entity) -> Result<Self, String> {
        let (start, months) = cfg.prepare()?;
        Ok(Self { cfg, months, start })
    }

    pub(crate) fn projection(&self) -> Projection<'_> {
        Projection {
            revenue: Vec::with_capacity(self.cfg.channels.len()),
            cogs: Vec::with_capacity(self.cfg.channels.len()),
            opex: Vec::with_capacity(self.cfg.opex.len()),
            cfg: &self.cfg,
            months: &self.months,
            start: self.start,
        }
    }
}

impl Projection<'_> {
    fn sales(&mut self, i: usize, growth: &mut [f64], with_costs: bool) -> Result<f64, String> {
        let calendar = (self.start + i) % 12;
        self.revenue.clear();
        self.cogs.clear();
        for (factor, channel) in growth.iter_mut().zip(&self.cfg.channels) {
            if i > 0 && i.is_multiple_of(12) {
                *factor = (1.0 + channel.growth_rate).powf((i / 12) as f64);
            }
            let amount = channel.annual_revenue * channel.seasonality[calendar] * *factor;
            self.revenue.push(amount);
            if with_costs {
                self.cogs.push(channel.cogs_pct * amount);
            }
        }
        total(&self.revenue, self.months.len(), "revenue")
            .map_err(|e| format!("{}: {e}", self.months[i]))
    }

    pub fn run(
        mut self,
        mut record: impl FnMut(&Self, usize, Month) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut balances = Balances::new(&self.cfg.opening_balances);
        let mut sales = Vec::with_capacity(self.months.len());
        let mut growth = vec![1.0; self.cfg.channels.len()];
        let mut service = opening_debt(&self.cfg.debt);
        for i in 0..self.months.len() {
            let revenue = self.sales(i, &mut growth, true)?;
            sales.push(revenue);
            expenses(&self.cfg.opex, i, revenue, &mut self.opex);
            let context = |e| format!("{}: {e}", self.months[i]);
            let cogs = total(&self.cogs, self.months.len(), "cogs").map_err(context)?;
            advance_debt(&self.cfg.debt, &mut service).map_err(context)?;
            let wc = balances
                .advance(&self.cfg.working_capital, &sales, cogs)
                .map_err(context)?;
            let opex = total(&self.opex, self.months.len(), "opex").map_err(context)?;
            let [interest, principal, ending_debt] = debt_totals(&service).map_err(context)?;
            let month = Month {
                revenue,
                cogs,
                opex,
                interest,
                principal,
                ending_debt,
                wc,
            };
            record(&self, i, month).map_err(context)?;
        }
        Ok(())
    }
}

fn expenses(lines: &[Expense], index: usize, revenue: f64, amounts: &mut Vec<f64>) {
    amounts.clear();
    let year_offset = (index / 12) as f64;
    amounts.extend(lines.iter().map(|line| match line.kind {
        ExpenseKind::Fixed => {
            if line.escalation_rate == 0.0 {
                line.monthly_amount
            } else {
                line.monthly_amount * (1.0 + line.escalation_rate).powf(year_offset)
            }
        }
        ExpenseKind::Variable => revenue * line.pct_of_revenue,
    }));
}

fn total(values: &[f64], periods: usize, label: &str) -> Result<f64, String> {
    // A one-month Python table has contiguous rows. Otherwise the sum
    // strides across columns in input order, starting at positive zero.
    let total = if periods == 1 {
        0.0 + forecast_sum(values)
    } else {
        values.iter().fold(0.0, |total, x| total + x)
    };
    if values.len() > 1 {
        check_gap(values.iter().copied().chain([-total]), label)?;
    }
    Ok(total)
}

fn opening_debt(loans: &[Debt]) -> Vec<[f64; 3]> {
    loans.iter().map(|loan| [0.0, 0.0, loan.balance]).collect()
}

fn advance_debt(loans: &[Debt], service: &mut [[f64; 3]]) -> Result<(), String> {
    for (loan, row) in loans.iter().zip(service) {
        let opening = row[2];
        let interest = opening * (loan.annual_rate / 12.0);
        let principal = match loan.kind {
            DebtKind::TermLoan => loan.monthly_principal.min(opening),
            DebtKind::Loc => 0.0,
        };
        let closing = opening - principal;
        check_gap([opening, -principal, -closing], "loan balance")?;
        *row = [interest, principal, closing];
    }
    Ok(())
}

fn debt_totals(service: &[[f64; 3]]) -> Result<[f64; 3], String> {
    let debt_total = |index: usize, label| {
        let values = service.iter().map(|line| line[index]);
        let total = values.clone().fold(0.0, |a, b| a + b);
        check_gap(values.chain([-total]), label).map(|_| total)
    };
    Ok([
        debt_total(0, "interest")?,
        debt_total(1, "principal")?,
        debt_total(2, "ending_debt")?,
    ])
}

fn debt_row([interest, principal, ending]: [f64; 3]) -> Result<Row, String> {
    numbers([
        ("interest", interest),
        ("principal", principal),
        ("ending_debt", ending),
    ])
}

fn capital_row(wc: Movement, show_bad_debts: bool) -> Result<Row, String> {
    let mut row = numbers([
        ("ar", wc.ar),
        ("ap", wc.ap),
        ("inventory", wc.inventory),
        ("d_ar", wc.d_ar),
        ("d_ap", wc.d_ap),
        ("d_inventory", wc.d_inventory),
        ("wc_cash_impact", wc.impact()),
    ])?;
    if let Some(c) = wc.collections.filter(|_| show_bad_debts) {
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
    Ok(row)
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
    EntityConfig::new(parse(config)?)?.schedules()
}

/// Project sales by channel without calculating the other schedules.
pub fn revenue_from_config(config: &str) -> Result<MonthlyTable, String> {
    EntityConfig::new(parse(config)?)?.revenue()
}

/// Calculate interest, principal and closing balances for each configured month.
pub fn debt_from_config(config: &str) -> Result<MonthlyTable, String> {
    EntityConfig::new(parse(config)?)?.debt()
}

impl EntityConfig {
    /// Project all five schedules in one pass.
    pub fn schedules(&self) -> Result<Schedules, String> {
        let mut tables = Schedules::default();
        self.projection().run(|p, i, m| {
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
                debt_row([m.interest, m.principal, m.ending_debt])?,
            );
            tables.working_capital.insert(
                key.clone(),
                capital_row(m.wc, p.cfg.working_capital.bad_debt_share > 0.0)?,
            );
            Ok(())
        })?;
        Ok(tables)
    }

    /// Project sales by channel for the configured months.
    pub fn revenue(&self) -> Result<MonthlyTable, String> {
        let mut p = self.projection();
        let mut growth = vec![1.0; p.cfg.channels.len()];
        let mut rows = MonthlyTable::new();
        for i in 0..p.months.len() {
            let sum = p.sales(i, &mut growth, false)?;
            let names = p.cfg.channels.iter().map(|c| c.name.as_str());
            rows.insert(p.months[i].clone(), breakdown(names, &p.revenue, sum)?);
        }
        Ok(rows)
    }

    /// Project debt from the original loan balances.
    pub fn debt(&self) -> Result<MonthlyTable, String> {
        let mut service = opening_debt(&self.cfg.debt);
        let mut rows = MonthlyTable::new();
        for period in &self.months {
            let context = |e| format!("{period}: {e}");
            advance_debt(&self.cfg.debt, &mut service).map_err(context)?;
            let row = debt_row(debt_totals(&service).map_err(context)?)?;
            rows.insert(period.clone(), row);
        }
        Ok(rows)
    }

    /// Calculate costs for the channels and months in the supplied sales.
    pub fn cogs(&self, revenue: &MonthlyTable) -> Result<MonthlyTable, String> {
        costs(&self.cfg, revenue)
    }

    /// Calculate expenses using the supplied months and sales totals.
    pub fn opex(&self, revenue: &MonthlyTable) -> Result<MonthlyTable, String> {
        operating_expenses(&self.cfg, revenue)
    }

    /// Calculate working capital for matching sales and cost months.
    pub fn working_capital(
        &self,
        revenue: &MonthlyTable,
        cogs: &MonthlyTable,
    ) -> Result<MonthlyTable, String> {
        capital(&self.cfg, revenue, cogs)
    }
}

fn supplied_rows(config: &str) -> Result<Entity, String> {
    let mut cfg: Entity = parse(config)?;
    cfg.validate_for_supplied_rows()?;
    Ok(cfg)
}

/// Apply each configured cost percentage to that channel's supplied sales.
/// Only the configured channel columns are used. The caller supplies the months.
pub fn cogs_from_config(config: &str, revenue: &MonthlyTable) -> Result<MonthlyTable, String> {
    costs(&supplied_rows(config)?, revenue)
}

fn costs(cfg: &Entity, revenue: &MonthlyTable) -> Result<MonthlyTable, String> {
    months(revenue, false)?;
    let mut costs = Vec::with_capacity(cfg.channels.len());
    let mut rows = MonthlyTable::new();
    for (period, row) in revenue {
        costs.clear();
        for channel in &cfg.channels {
            let sales = number(row, period, &channel.name)?.value();
            costs.push(channel.cogs_pct * sales);
        }
        let sum = total(&costs, revenue.len(), "cogs").map_err(|e| format!("{period}: {e}"))?;
        let names = cfg.channels.iter().map(|c| c.name.as_str());
        rows.insert(period.clone(), breakdown(names, &costs, sum)?);
    }
    Ok(rows)
}

/// Calculate operating expenses for the supplied months. Variable expenses
/// use the supplied total revenue. Fixed expenses only require month keys.
pub fn opex_from_config(config: &str, revenue: &MonthlyTable) -> Result<MonthlyTable, String> {
    operating_expenses(&supplied_rows(config)?, revenue)
}

fn operating_expenses(cfg: &Entity, revenue: &MonthlyTable) -> Result<MonthlyTable, String> {
    months(revenue, false)?;
    let mut amounts = Vec::with_capacity(cfg.opex.len());
    let variable = cfg
        .opex
        .iter()
        .any(|e| matches!(e.kind, ExpenseKind::Variable));
    let mut rows = MonthlyTable::new();
    for (index, (period, row)) in revenue.iter().enumerate() {
        let sales = if variable {
            number(row, period, "total")?.value()
        } else {
            0.0
        };
        expenses(&cfg.opex, index, sales, &mut amounts);
        let sum = total(&amounts, revenue.len(), "opex").map_err(|e| format!("{period}: {e}"))?;
        let names = cfg.opex.iter().map(|e| e.name.as_str());
        rows.insert(period.clone(), breakdown(names, &amounts, sum)?);
    }
    Ok(rows)
}

/// Calculate working capital from the total sales and cost of sales for
/// the same months. Each row advances the collection schedule by one period.
pub fn working_capital_from_config(
    config: &str,
    revenue: &MonthlyTable,
    cogs: &MonthlyTable,
) -> Result<MonthlyTable, String> {
    capital(&supplied_rows(config)?, revenue, cogs)
}

fn capital(
    cfg: &Entity,
    revenue: &MonthlyTable,
    cogs: &MonthlyTable,
) -> Result<MonthlyTable, String> {
    months(revenue, false)?;
    if revenue.keys().ne(cogs.keys()) {
        return Err("revenue and cogs must cover the same months".into());
    }
    let mut balances = Balances::new(&cfg.opening_balances);
    let mut sales = Vec::with_capacity(revenue.len());
    let mut rows = MonthlyTable::new();
    let wc = &cfg.working_capital;
    for ((period, row), costs) in revenue.iter().zip(cogs.values()) {
        sales.push(number(row, period, "total")?.value());
        let cost = number(costs, period, "total")?.value();
        let movement = balances
            .advance(wc, &sales, cost)
            .map_err(|e| format!("{period}: {e}"))?;
        rows.insert(
            period.clone(),
            capital_row(movement, wc.bad_debt_share > 0.0)?,
        );
    }
    Ok(rows)
}

#[cfg(test)]
#[path = "schedule_components_tests.rs"]
mod tests;
