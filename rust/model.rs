//! Monthly operating, financing and cash projections for an entity configuration.

use yaml_serde::Value;

use crate::MonthlyTable;
use crate::capital::reconcile;
use crate::entity::{Entity, finite};
use crate::inputs::parse;
use crate::schedules::{EntityConfig, Month, Projection, Row, numbers};
use crate::settlement::Payroll;

#[derive(Default)]
struct Tax {
    available: f64,
    uncertain: f64,
    year_income: f64,
    provided: f64,
}

impl Tax {
    fn expense(&mut self, cfg: &Entity, index: usize, income: f64) -> Result<f64, String> {
        let Some(annual) = &cfg.income_tax else {
            let profit = income.max(0.0);
            let used = self.available.min(profit);
            self.available -= used;
            return Ok((profit - used) * cfg.tax_rate);
        };
        if index > 0 && index.is_multiple_of(12) {
            if self.year_income >= 0.0 {
                self.available = (self.available - self.year_income).max(0.0);
            } else {
                match annual.forecast_losses_deductible {
                    Some(true) => self.available -= self.year_income,
                    None => self.uncertain -= self.year_income,
                    Some(false) => (),
                }
            }
            finite(self.available, "loss balance")?;
            finite(self.uncertain, "uncertain loss balance")?;
            self.year_income = 0.0;
            self.provided = 0.0;
        }
        self.year_income += income;
        finite(self.year_income, "income to date")?;
        if self.uncertain > 0.0 && cfg.tax_rate > 0.0 && self.year_income > self.available {
            return Err(
                "a forecast loss would reduce tax, set income_tax.forecast_losses_deductible"
                    .into(),
            );
        }
        let provision = cfg.tax_rate * (self.year_income - self.available).max(0.0);
        let expense = provision - self.provided;
        self.provided = provision;
        Ok(expense)
    }
}

#[derive(Default)]
pub(crate) struct Cash {
    tax: Tax,
    change: f64,
    residual: f64,
}

impl Cash {
    pub fn new(cfg: &Entity) -> Self {
        let mut cash = Self::default();
        cash.tax.available = cfg.opening_balances.nol;
        cash
    }

    fn income(
        &mut self,
        p: &Projection,
        i: usize,
        m: &Month,
        payroll: Option<&Payroll>,
    ) -> Result<(Row, f64), String> {
        let cfg = p.cfg;
        let gross = m.revenue - m.cogs;
        let bad = m.revenue * cfg.working_capital.bad_debt_share;
        let cost = payroll.map_or(0.0, Payroll::cost);
        let ebitda = gross - m.opex - bad - cost;
        let pretax = ebitda - cfg.da_monthly - m.interest;
        let tax = self.tax.expense(cfg, i, pretax)?;
        let mut row = numbers([
            ("revenue", m.revenue),
            ("cogs", m.cogs),
            ("gross_profit", gross),
            ("opex", m.opex),
            ("ebitda", ebitda),
            ("da", cfg.da_monthly),
            ("interest", m.interest),
            ("pretax_income", pretax),
            ("tax", tax),
            ("net_income", pretax - tax),
            ("wc_cash_impact", m.wc.impact()),
            ("capex", cfg.capex_monthly),
            ("principal", m.principal),
        ])?;
        if let Some(pay) = payroll {
            row.insert("payroll".into(), Value::from(cost));
            row.insert("payroll_paid".into(), Value::from(pay.paid()));
        }
        if cfg.working_capital.bad_debt_share > 0.0 {
            row.insert("bad_debts".into(), Value::from(bad));
        }
        let paid = if let Some(annual) = &cfg.income_tax {
            let paid = annual.payments.get(&p.months[i]).copied().unwrap_or(0.0);
            row.insert("tax_paid".into(), Value::from(paid));
            paid
        } else {
            tax
        };
        Ok((row, paid))
    }

    pub fn row(
        &mut self,
        p: &Projection,
        i: usize,
        m: &Month,
        payroll: Option<&Payroll>,
    ) -> Result<Row, String> {
        let (mut row, paid) = self.income(p, i, m, payroll)?;
        let cfg = p.cfg;
        let opening = cfg.opening_balances.cash + self.change;
        complete(&mut row, cfg.opening_balances.cash, &mut self.change)?;
        if let Some([receipts, purchase, stock_change, payables]) = m.wc.scheduled {
            let cash = [
                receipts,
                purchase,
                stock_change,
                payables,
                -m.opex,
                -m.interest,
                -paid,
                -payroll.map_or(0.0, Payroll::paid),
            ];
            reconcile(
                cash.into_iter()
                    .chain([-amount(&row, "operating_cash_flow")?]),
                "operating cash",
            )?;
            // Keep sub-tolerance rounding across months in the closing check.
            let closing = [
                opening,
                -cfg.capex_monthly,
                -m.principal,
                -amount(&row, "ending_cash")?,
                self.residual,
            ];
            self.residual = reconcile(cash.into_iter().chain(closing), "closing cash")?;
        }
        Ok(row)
    }
}

pub(crate) fn profit_and_loss(mut forecast: Row) -> Row {
    forecast.retain(|line, _| {
        matches!(
            line.as_str(),
            "revenue"
                | "cogs"
                | "gross_profit"
                | "opex"
                | "bad_debts"
                | "payroll"
                | "ebitda"
                | "da"
                | "interest"
                | "pretax_income"
                | "tax"
                | "net_income"
        )
    });
    forecast
}

pub(crate) fn amount(row: &Row, line: &str) -> Result<f64, String> {
    row.get(line)
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .ok_or_else(|| format!("need a finite {line}"))
}

fn complete(row: &mut Row, opening: f64, cumulative: &mut f64) -> Result<(), String> {
    let mut operating =
        amount(row, "net_income")? + amount(row, "da")? + amount(row, "wc_cash_impact")?;
    if row.contains_key("tax_paid") {
        operating = operating + amount(row, "tax")? - amount(row, "tax_paid")?;
    }
    if row.contains_key("payroll") {
        operating = operating + amount(row, "payroll")? - amount(row, "payroll_paid")?;
    }
    let free = operating - amount(row, "capex")?;
    let change = free - amount(row, "principal")?;
    *cumulative += change;
    for (line, value) in [
        ("operating_cash_flow", operating),
        ("free_cash_flow", free),
        ("change_in_cash", change),
        ("ending_cash", opening + *cumulative),
    ] {
        finite(value, line)?;
        row.insert(line.into(), Value::from(value));
    }
    Ok(())
}

fn check_base_row(row: &Row, first: &Row) -> Result<(), String> {
    if row.contains_key("payroll")
        || row.contains_key("payroll_paid")
        || row.contains_key("tax_paid") != first.contains_key("tax_paid")
    {
        return Err("receipt shifts require a consistent base cash flow table".into());
    }
    Ok(())
}

/// Move one receipt in a table returned by [cashflow_from_config].
/// Recompute the cash rows in an independent copy and retain the income statement.
pub fn apply_receipt_delay(
    forecast: &MonthlyTable,
    month: &str,
    to_month: &str,
    value: f64,
) -> Result<MonthlyTable, String> {
    crate::monthly::months(forecast, true)?;
    finite(value, "receipt amount")?;
    if !forecast.contains_key(month) || !forecast.contains_key(to_month) {
        return Err("both receipt months must be in the forecast".into());
    }
    let mut rows = forecast.clone();
    if month == to_month {
        return Ok(rows);
    }
    // The source table stores the first close and movement, not opening cash.
    let first = &forecast.first_key_value().unwrap().1;
    let opening = amount(first, "ending_cash")? - amount(first, "change_in_cash")?;
    let mut cumulative = 0.0;
    for (key, row) in &mut rows {
        check_base_row(row, first)?;
        if key == month || key == to_month {
            let old = amount(row, "wc_cash_impact")?;
            let shifted = if key == month {
                old - value
            } else {
                old + value
            };
            row.insert("wc_cash_impact".into(), Value::from(shifted));
        }
        complete(row, opening, &mut cumulative).map_err(|e| format!("{key}: {e}"))?;
    }
    Ok(rows)
}

/// Build the base monthly cash flow table from an OzFPA entity YAML document.
/// The returned rows can be used directly by [crate::holdout_backtest].
/// Tax is a forecast assumption. The separate payroll and GST layers of the
/// three-way model are outside this calculation.
pub fn cashflow_from_config(config: &str) -> Result<MonthlyTable, String> {
    monthly_cashflow(parse(config)?)
}

pub(crate) fn monthly_cashflow(config: Entity) -> Result<MonthlyTable, String> {
    EntityConfig::new(config)?.cashflow()
}

pub(crate) fn run_cashflow(cfg: Entity, record: impl FnMut(&str, Row)) -> Result<(), String> {
    EntityConfig::new(cfg)?.run_cashflow(record)
}

impl EntityConfig {
    /// Build the base cash flow table from the original monthly inputs.
    pub fn cashflow(&self) -> Result<MonthlyTable, String> {
        let mut rows = MonthlyTable::new();
        self.run_cashflow(|month, row| {
            rows.insert(month.to_owned(), row);
        })?;
        Ok(rows)
    }

    fn run_cashflow(&self, mut record: impl FnMut(&str, Row)) -> Result<(), String> {
        let projection = self.projection();
        let mut cash = Cash::new(projection.cfg);
        projection.run(|p, i, activity| {
            record(&p.months[i], cash.row(p, i, &activity, None)?);
            Ok(())
        })
    }
}
