//! Monthly operating, financing and cash projections for an entity configuration.

use std::collections::BTreeMap;

use yaml_serde::Value;

use crate::MonthlyTable;
use crate::capital::{Balances, reconcile};
use crate::entity::{Debt, DebtKind, Entity, ExpenseKind, finite};
use crate::inputs::parse;
use crate::score::forecast_sum;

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

fn service(debt: &mut [Debt]) -> (f64, f64) {
    let (mut interest, mut principal) = (0.0, 0.0);
    for loan in debt {
        interest += loan.balance * (loan.annual_rate / 12.0);
        if matches!(loan.kind, DebtKind::TermLoan) {
            let payment = loan.monthly_principal.min(loan.balance);
            principal += payment;
            loan.balance -= payment;
        }
    }
    (interest, principal)
}

// With one period the reference table's row is contiguous. With more
// periods the row strides across columns and adds them in input order.
fn across(months: usize, values: impl Iterator<Item = f64>) -> f64 {
    if months == 1 {
        // The table starts the reduction at positive zero, including an empty expense row.
        0.0 + forecast_sum(&values.collect::<Vec<_>>())
    } else {
        values.fold(0.0, |total, x| total + x)
    }
}

fn trading(
    cfg: &Entity,
    calendar: usize,
    growth: &[f64],
    amounts: &mut Vec<f64>,
) -> (f64, f64, f64) {
    amounts.clear();
    amounts.extend(
        cfg.channels
            .iter()
            .zip(growth)
            .map(|(c, g)| c.annual_revenue * c.seasonality[calendar] * g),
    );
    let n = cfg.horizon_months;
    let revenue = across(n, amounts.iter().copied());
    let cost = across(
        n,
        cfg.channels
            .iter()
            .zip(amounts)
            .map(|(c, x)| c.cogs_pct * *x),
    );
    let expenses = across(
        n,
        cfg.opex.iter().map(|line| match line.kind {
            ExpenseKind::Fixed => line.monthly_amount,
            ExpenseKind::Variable => revenue * line.pct_of_revenue,
        }),
    );
    (revenue, cost, expenses)
}

#[derive(Default)]
struct Cash {
    sales: Vec<f64>,
    tax: Tax,
    change: f64,
    residual: f64,
}

impl Cash {
    fn row(
        &mut self,
        cfg: &mut Entity,
        balances: &mut Balances,
        month: &str,
        trading: (f64, f64, f64),
    ) -> Result<BTreeMap<String, Value>, String> {
        let (revenue, cogs, opex) = trading;
        self.sales.push(revenue);
        let wc = &cfg.working_capital;
        let (impact, scheduled) = balances.cash_impact(wc, &self.sales, cogs)?;
        let (interest, principal) = service(&mut cfg.debt);
        let gross = revenue - cogs;
        let bad = revenue * wc.bad_debt_share;
        let ebitda = gross - opex - bad;
        let pretax = ebitda - cfg.da_monthly - interest;
        let tax = self.tax.expense(cfg, self.sales.len() - 1, pretax)?;
        let mut row = BTreeMap::new();
        if wc.bad_debt_share > 0.0 {
            row.insert("bad_debts".into(), Value::from(bad));
        }
        let paid = if let Some(annual) = &cfg.income_tax {
            let paid = annual.payments.get(month).copied().unwrap_or(0.0);
            row.insert("tax_paid".into(), Value::from(paid));
            paid
        } else {
            tax
        };
        for (line, value) in [
            ("revenue", revenue),
            ("cogs", cogs),
            ("gross_profit", gross),
            ("opex", opex),
            ("ebitda", ebitda),
            ("da", cfg.da_monthly),
            ("interest", interest),
            ("pretax_income", pretax),
            ("tax", tax),
            ("net_income", pretax - tax),
            ("wc_cash_impact", impact),
            ("capex", cfg.capex_monthly),
            ("principal", principal),
        ] {
            finite(value, line)?;
            row.insert(line.into(), Value::from(value));
        }
        let opening = cfg.opening_balances.cash + self.change;
        complete(&mut row, cfg.opening_balances.cash, &mut self.change)?;
        if let Some([receipts, purchase, stock_change, payables]) = scheduled {
            let cash = [
                receipts,
                purchase,
                stock_change,
                payables,
                -opex,
                -interest,
                -paid,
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
                -principal,
                -amount(&row, "ending_cash")?,
                self.residual,
            ];
            self.residual = reconcile(cash.into_iter().chain(closing), "closing cash")?;
        }
        Ok(row)
    }
}

fn amount(row: &BTreeMap<String, Value>, line: &str) -> Result<f64, String> {
    row.get(line)
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .ok_or_else(|| format!("need a finite {line}"))
}

fn complete(
    row: &mut BTreeMap<String, Value>,
    opening: f64,
    cumulative: &mut f64,
) -> Result<(), String> {
    let mut operating =
        amount(row, "net_income")? + amount(row, "da")? + amount(row, "wc_cash_impact")?;
    if row.contains_key("tax_paid") {
        operating = operating + amount(row, "tax")? - amount(row, "tax_paid")?;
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
        if row.contains_key("payroll")
            || row.contains_key("payroll_paid")
            || row.contains_key("tax_paid") != first.contains_key("tax_paid")
        {
            return Err("receipt shifts require a consistent base cash flow table".into());
        }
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
    let mut cfg: Entity = parse(config)?;
    let (start, months) = cfg.prepare()?;
    let mut balances = Balances::new(&cfg.opening_balances);
    let mut cash = Cash::default();
    cash.tax.available = cfg.opening_balances.nol;
    let mut growth = vec![1.0; cfg.channels.len()];
    let mut amounts = Vec::with_capacity(cfg.channels.len());
    let mut rows = MonthlyTable::new();
    for (i, month) in months.into_iter().enumerate() {
        if i > 0 && i.is_multiple_of(12) {
            for (factor, channel) in growth.iter_mut().zip(&cfg.channels) {
                *factor = (1.0 + channel.growth_rate).powf((i / 12) as f64);
            }
        }
        let activity = trading(&cfg, (start + i) % 12, &growth, &mut amounts);
        let row = cash
            .row(&mut cfg, &mut balances, &month, activity)
            .map_err(|e| format!("{month}: {e}"))?;
        rows.insert(month, row);
    }
    Ok(rows)
}
