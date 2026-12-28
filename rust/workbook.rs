//! Emit the same live formulas as the Python monthly workbook.

use jiff::civil::Date;
use rust_xlsxwriter::{Format, Workbook, Worksheet, XlsxError, column_number_to_name};
use serde::Deserialize;

use crate::assumptions::model_yaml;
use crate::entity::{DebtKind, Entity, ExpenseKind};
use crate::model::run_cashflow;

#[path = "workbook_checks.rs"]
mod checks;
#[path = "workbook_inputs.rs"]
mod inputs;

pub(crate) const SHEETS: [&str; 3] = ["Assumptions", "Model", "Checks"];
pub(crate) const INPUT_COLOUR: u32 = 0x0000FF;
const AMOUNTS: &str = "[>=1000000]#,##0.0,,\"M\";[>=100000]#,##0,\"K\";#,##0";
const CHECK_STATUS: &str = "=Checks!$B$1";
const CHECK_TOLERANCE: f64 = 1e-6;
const EXCEL_FUNCTION_ARGUMENTS: usize = 255;
const EXCEL_FORMULA_LENGTH: usize = 8192;

pub(crate) fn build(
    config: &str,
    inputs_updated: Option<Date>,
) -> Result<(Workbook, String), String> {
    let mut cfg = Entity::deserialize(&model_yaml(config)?).map_err(|error| error.to_string())?;
    let (first_month, months) = cfg.check_assumptions()?;
    let days = cfg.working_capital.workbook_days()?;
    if cfg.income_tax.is_some() {
        return Err("the Excel export does not support income_tax: its tax rows use the monthly approximation".into());
    }
    if cfg.debt.len() > EXCEL_FUNCTION_ARGUMENTS {
        return Err(format!(
            "the Excel debt checks support up to {EXCEL_FUNCTION_ARGUMENTS} instruments"
        ));
    }
    let entity = cfg.name.clone();
    let workbook = render(&cfg, first_month, &months, days, inputs_updated)
        .map_err(|error| error.to_string())?;
    // The workbook uses raw seasonal weights. The engine normalises its own
    // inputs and refuses forecasts with inconsistent or non-finite cash flows.
    run_cashflow(cfg, |_, _| {})?;
    Ok((workbook, entity))
}

fn render(
    cfg: &Entity,
    first_month: usize,
    months: &[String],
    days: [f64; 3],
    inputs_updated: Option<Date>,
) -> Result<Workbook, XlsxError> {
    let mut workbook = Workbook::new();
    let season_rows = inputs::assumptions(&mut workbook, cfg, days, inputs_updated)?;
    let columns: Vec<_> = (1..=months.len() as u16)
        .map(column_number_to_name)
        .collect();
    let sheet = workbook.add_worksheet();
    sheet.set_name(SHEETS[1])?.set_formula_result_default("");
    sheet.set_freeze_panes(1, 1)?;
    sheet.write_formula_with_format(0, 0, CHECK_STATUS, &Format::new().set_bold())?;
    for (index, month) in months.iter().enumerate() {
        sheet.write_string(0, index as u16 + 1, month)?;
    }
    let checks = model(
        &mut ModelRows {
            sheet,
            columns: &columns,
            next: 2,
            amount: Format::new().set_num_format(AMOUNTS),
            scientific: Format::new().set_num_format("0.00E+00"),
        },
        cfg,
        first_month,
        &season_rows,
    )?;
    checks::write(&mut workbook, &columns, checks)?;
    Ok(workbook)
}

struct Month<'a> {
    index: usize,
    column: &'a str,
    previous: Option<&'a str>,
}

impl Month<'_> {
    fn prior(&self, row: u32, opening: &str) -> String {
        match self.previous {
            Some(column) => format!("{column}{row}"),
            None => opening.to_owned(),
        }
    }
}

// Row references are 1-based, as in the stored Excel formulas.
struct ModelRows<'a> {
    sheet: &'a mut Worksheet,
    columns: &'a [String],
    next: u32,
    amount: Format,
    scientific: Format,
}

impl ModelRows<'_> {
    fn row(
        &mut self,
        label: &str,
        scientific: bool,
        formula: impl Fn(Month<'_>, u32) -> String,
    ) -> Result<u32, XlsxError> {
        let row = self.next;
        self.next += 1;
        self.sheet.write_string(row - 1, 0, label)?;
        let format = if scientific {
            &self.scientific
        } else {
            &self.amount
        };
        for (index, column) in self.columns.iter().enumerate() {
            let previous = index
                .checked_sub(1)
                .map(|previous| self.columns[previous].as_str());
            let month = Month {
                index,
                column,
                previous,
            };
            let formula = formula(month, row);
            if formula.len() > EXCEL_FORMULA_LENGTH + 1 {
                return Err(XlsxError::ParameterError(format!(
                    "{label} formula in {column}{row} exceeds Excel's {EXCEL_FORMULA_LENGTH}-character limit"
                )));
            }
            self.sheet.write_formula_with_format(
                row - 1,
                index as u16 + 1,
                formula.as_str(),
                format,
            )?;
        }
        Ok(row)
    }

    fn line(&mut self, label: &str, formula: impl Fn(&str) -> String) -> Result<u32, XlsxError> {
        self.row(label, false, |month, _| formula(month.column))
    }
}

fn terms(rows: &[u32], column: &str, separator: &str) -> String {
    rows.iter()
        .map(|row| format!("{column}{row}"))
        .collect::<Vec<_>>()
        .join(separator)
}

fn contiguous(rows: &[u32], column: &str) -> String {
    match rows {
        [] => "=0".to_owned(),
        [first, .., last] => format!("=SUM({column}{first}:{column}{last})"),
        [only] => format!("=SUM({column}{only}:{column}{only})"),
    }
}

fn explicit(rows: &[u32], column: &str) -> String {
    if rows.is_empty() {
        "=0".to_owned()
    } else {
        format!("={}", terms(rows, column, "+"))
    }
}

fn debt_schedule(
    rows: &mut ModelRows<'_>,
    cfg: &Entity,
) -> Result<(Vec<u32>, Vec<u32>), XlsxError> {
    let mut interest = Vec::with_capacity(cfg.debt.len());
    let mut principal = Vec::with_capacity(cfg.debt.len());
    for (index, debt) in cfg.debt.iter().enumerate() {
        let n = index + 1;
        let opening = format!("debt_open_{n}");
        let term_loan = matches!(debt.kind, DebtKind::TermLoan);
        let balance = rows.row(&format!("debt_balance_{n}"), false, |month, row| {
            let prior = month.prior(row, &opening);
            if term_loan {
                format!("={prior}-MIN(debt_prin_{n},{prior})")
            } else {
                format!("={prior}")
            }
        })?;
        interest.push(rows.row(&format!("interest_{n}"), false, |month, _| {
            format!("={}*debt_rate_{n}/12", month.prior(balance, &opening))
        })?);
        principal.push(rows.row(&format!("principal_{n}"), false, |month, _| {
            if term_loan {
                format!("=MIN(debt_prin_{n},{})", month.prior(balance, &opening))
            } else {
                "=0".to_owned()
            }
        })?);
    }
    Ok((interest, principal))
}

struct Checks {
    rows: Vec<(&'static str, u32)>,
    direct_cash: u32,
    rounding: u32,
}

struct Operations {
    channel_rows: Vec<u32>,
    expense_rows: Vec<u32>,
    revenue: u32,
    cogs: u32,
    gross: u32,
    opex: u32,
}

struct Income {
    interest_parts: Vec<u32>,
    principal_parts: Vec<u32>,
    da: u32,
    interest: u32,
    principal: u32,
    pretax: u32,
    tax: u32,
    net: u32,
}

struct CashFlow {
    ar: u32,
    ap: u32,
    stock: u32,
    capex: u32,
    change: u32,
    cash: u32,
}

fn operations(
    rows: &mut ModelRows<'_>,
    cfg: &Entity,
    first_month: usize,
    season_rows: &[u32],
) -> Result<Operations, XlsxError> {
    let mut channel_rows = Vec::with_capacity(season_rows.len());
    for (index, season_row) in season_rows.iter().enumerate() {
        let n = index + 1;
        channel_rows.push(rows.row(&format!("revenue_ch{n}"), false, |month, _| {
            let season = column_number_to_name(((first_month + month.index) % 12 + 1) as u16);
            let year = month.index / 12;
            format!("=rev_annual_ch{n}*(Assumptions!${season}${season_row}/SUM(seasonality_ch{n}))*(1+growth_ch{n})^{year}")
        })?);
    }
    let revenue = rows.line("revenue", |c| contiguous(&channel_rows, c))?;
    let cogs = rows.line("cogs", |c| {
        let products = channel_rows
            .iter()
            .enumerate()
            .map(|(i, row)| format!("{c}{row}*cogs_pct_ch{}", i + 1))
            .collect::<Vec<_>>()
            .join("+");
        format!("={products}")
    })?;
    let gross = rows.line("gross_profit", |c| format!("={c}{revenue}-{c}{cogs}"))?;
    let mut expense_rows = Vec::with_capacity(cfg.opex.len());
    for (index, expense) in cfg.opex.iter().enumerate() {
        let n = index + 1;
        let cost = |month: Month<'_>, _| match expense.kind {
            ExpenseKind::Fixed if expense.escalation_rate != 0.0 => {
                let year = month.index / 12;
                format!("=opex_amount_{n}*(1+opex_escalation_{n})^{year}")
            }
            ExpenseKind::Fixed => format!("=opex_amount_{n}"),
            ExpenseKind::Variable => format!("={}{revenue}*opex_pct_{n}", month.column),
        };
        expense_rows.push(rows.row(&format!("opex_{n}"), false, cost)?);
    }
    let opex = rows.line("opex", |c| contiguous(&expense_rows, c))?;
    Ok(Operations {
        channel_rows,
        expense_rows,
        revenue,
        cogs,
        gross,
        opex,
    })
}

fn income(
    rows: &mut ModelRows<'_>,
    cfg: &Entity,
    operations: &Operations,
) -> Result<Income, XlsxError> {
    let Operations { gross, opex, .. } = *operations;
    let ebitda = rows.line("ebitda", |c| format!("={c}{gross}-{c}{opex}"))?;
    let da = rows.line("da", |_| "=da_monthly".into())?;
    let (interest_parts, principal_parts) = debt_schedule(rows, cfg)?;
    let interest = rows.line("interest", |c| explicit(&interest_parts, c))?;
    let principal = rows.line("principal", |c| explicit(&principal_parts, c))?;
    let pretax = rows.line("pretax_income", |c| {
        format!("={c}{ebitda}-{c}{da}-{c}{interest}")
    })?;

    let nol_open = rows.row("nol_opening", false, |month, row| {
        // The closing row follows the opening balance and utilisation.
        format!("={}", month.prior(row + 2, "open_nol"))
    })?;
    let nol_used = rows.line("nol_used", |c| {
        format!("=MIN({c}{nol_open},MAX(0,{c}{pretax}))")
    })?;
    rows.line("nol_closing", |c| format!("={c}{nol_open}-{c}{nol_used}"))?;
    let tax = rows.line("tax", |c| {
        format!("=(MAX(0,{c}{pretax})-{c}{nol_used})*tax_rate")
    })?;
    let net = rows.line("net_income", |c| format!("={c}{pretax}-{c}{tax}"))?;
    Ok(Income {
        interest_parts,
        principal_parts,
        da,
        interest,
        principal,
        pretax,
        tax,
        net,
    })
}

fn cash_flow(
    rows: &mut ModelRows<'_>,
    operations: &Operations,
    income: &Income,
) -> Result<CashFlow, XlsxError> {
    let Operations { revenue, cogs, .. } = *operations;
    let Income {
        net, da, principal, ..
    } = *income;
    let ar = rows.line("ar_balance", |c| format!("={c}{revenue}*(dso_days/30)"))?;
    let ap = rows.line("ap_balance", |c| format!("={c}{cogs}*(dpo_days/30)"))?;
    let stock = rows.line("inv_balance", |c| format!("={c}{cogs}*(dio_days/30)"))?;
    let working = rows.row("wc_cash_impact", false, |month, _| {
        let c = month.column;
        format!(
            "=-({c}{ar}-{})+({c}{ap}-{})-({c}{stock}-{})",
            month.prior(ar, "open_ar"),
            month.prior(ap, "open_ap"),
            month.prior(stock, "open_inventory")
        )
    })?;
    let operating = rows.line("operating_cash_flow", |c| {
        format!("={c}{net}+{c}{da}+{c}{working}")
    })?;
    let capex = rows.line("capex", |_| "=capex_monthly".into())?;
    let free = rows.line("free_cash_flow", |c| format!("={c}{operating}-{c}{capex}"))?;
    let change = rows.line("change_in_cash", |c| format!("={c}{free}-{c}{principal}"))?;
    let cash = rows.row("ending_cash", false, |month, row| {
        format!(
            "={}+{}{change}",
            month.prior(row, "open_cash"),
            month.column
        )
    })?;
    Ok(CashFlow {
        ar,
        ap,
        stock,
        capex,
        change,
        cash,
    })
}

fn model(
    rows: &mut ModelRows<'_>,
    cfg: &Entity,
    first_month: usize,
    season_rows: &[u32],
) -> Result<Checks, XlsxError> {
    let operations = operations(rows, cfg, first_month, season_rows)?;
    let income = income(rows, cfg, &operations)?;
    let flow = cash_flow(rows, &operations, &income)?;
    checks::evaluate(rows, operations, income, flow)
}
