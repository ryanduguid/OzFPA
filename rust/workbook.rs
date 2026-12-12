//! Emit the same live formulas as the Python monthly workbook.

use chrono::{Datelike, NaiveDate};
use rust_xlsxwriter::{Format, Workbook, Worksheet, XlsxError, column_number_to_name};
use serde::Deserialize;

use crate::assumptions::model_yaml;
use crate::entity::{DebtKind, Entity, ExpenseKind};
use crate::model::run_cashflow;

pub(crate) const SHEETS: [&str; 3] = ["Assumptions", "Model", "Checks"];
pub(crate) const INPUT_COLOUR: u32 = 0x0000FF;
const AMOUNTS: &str = "[>=1000000]#,##0.0,,\"M\";[>=100000]#,##0,\"K\";#,##0";
const CHECK_STATUS: &str = "=Checks!$B$1";
const CHECK_TOLERANCE: f64 = 1e-6;
const EXCEL_FUNCTION_ARGUMENTS: usize = 255;
const EXCEL_FORMULA_LENGTH: usize = 8192;

pub(crate) fn build(
    config: &str,
    inputs_updated: Option<NaiveDate>,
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
    inputs_updated: Option<NaiveDate>,
) -> Result<Workbook, XlsxError> {
    let mut workbook = Workbook::new();
    let season_rows = assumptions(&mut workbook, cfg, days, inputs_updated)?;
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
    checks_sheet(&mut workbook, &columns, checks)?;
    Ok(workbook)
}

fn assumptions(
    workbook: &mut Workbook,
    cfg: &Entity,
    [dso, dio, dpo]: [f64; 3],
    inputs_updated: Option<NaiveDate>,
) -> Result<Vec<u32>, XlsxError> {
    let mut sheet = Worksheet::new();
    sheet.set_name(SHEETS[0])?.set_formula_result_default("");
    sheet.write_string(0, 0, SHEETS[0])?;
    sheet.write_formula_with_format(0, 1, CHECK_STATUS, &Format::new().set_bold())?;
    sheet.write_string(0, 2, "Inputs last updated")?;
    if let Some(date) = inputs_updated {
        let epoch = NaiveDate::from_ymd_opt(1899, 12, 30).expect("valid Excel epoch");
        let days = (date - epoch).num_days();
        // Excel counts its fictitious 29 February 1900 as a day.
        let serial = days - i64::from((1..=60).contains(&days));
        if !(1..=9999).contains(&date.year()) {
            return Err(XlsxError::ParameterError(
                "input date is out of range".into(),
            ));
        }
        sheet.write_number_with_format(
            0,
            3,
            serial as f64,
            &Format::new().set_num_format("dd/mm/yyyy"),
        )?;
    } else {
        sheet.write_string(0, 3, "not given")?;
    }
    let blue = Format::new().set_font_color(INPUT_COLOUR);
    let money = blue.clone().set_num_format("#,##0");
    let percentage = blue.clone().set_num_format("0.0%");
    let day = blue.clone().set_num_format("0.0");
    let mut next = 2;
    let mut input = |name: &str, values: &[f64], format: &Format| {
        let row = next;
        next += 1;
        sheet.write_string(row - 1, 0, name)?;
        for (index, value) in values.iter().enumerate() {
            sheet.write_number_with_format(row - 1, index as u16 + 1, *value, format)?;
        }
        let mut range = format!("'Assumptions'!$B${row}");
        if values.len() > 1 {
            let last = column_number_to_name(values.len() as u16);
            range.push_str(&format!(":${last}${row}"));
        }
        workbook.define_name(name, &range)?;
        Ok::<_, XlsxError>(row)
    };
    let mut season_rows = Vec::with_capacity(cfg.channels.len());
    for (index, ch) in cfg.channels.iter().enumerate() {
        let n = index + 1;
        input(&format!("rev_annual_ch{n}"), &[ch.annual_revenue], &money)?;
        input(&format!("growth_ch{n}"), &[ch.growth_rate], &percentage)?;
        input(&format!("cogs_pct_ch{n}"), &[ch.cogs_pct], &percentage)?;
        season_rows.push(input(
            &format!("seasonality_ch{n}"),
            &ch.seasonality,
            &blue,
        )?);
    }
    for (index, expense) in cfg.opex.iter().enumerate() {
        let n = index + 1;
        match expense.kind {
            ExpenseKind::Fixed => input(
                &format!("opex_amount_{n}"),
                &[expense.monthly_amount],
                &money,
            )?,
            ExpenseKind::Variable => input(
                &format!("opex_pct_{n}"),
                &[expense.pct_of_revenue],
                &percentage,
            )?,
        };
    }
    let opening = &cfg.opening_balances;
    for (name, value, format) in [
        ("dso_days", dso, &day),
        ("dio_days", dio, &day),
        ("dpo_days", dpo, &day),
        ("tax_rate", cfg.tax_rate, &percentage),
        ("da_monthly", cfg.da_monthly, &money),
        ("capex_monthly", cfg.capex_monthly, &money),
        ("open_cash", opening.cash, &money),
        ("open_ar", opening.ar, &money),
        ("open_ap", opening.ap, &money),
        ("open_inventory", opening.inventory, &money),
        ("open_nol", opening.nol, &money),
    ] {
        input(name, &[value], format)?;
    }
    for (index, debt) in cfg.debt.iter().enumerate() {
        let n = index + 1;
        input(&format!("debt_open_{n}"), &[debt.balance], &money)?;
        input(&format!("debt_rate_{n}"), &[debt.annual_rate], &percentage)?;
        if matches!(debt.kind, DebtKind::TermLoan) {
            input(&format!("debt_prin_{n}"), &[debt.monthly_principal], &money)?;
        }
    }
    workbook.push_worksheet(sheet);
    Ok(season_rows)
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

fn model(
    rows: &mut ModelRows<'_>,
    cfg: &Entity,
    first_month: usize,
    season_rows: &[u32],
) -> Result<Checks, XlsxError> {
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
        expense_rows.push(rows.line(&format!("opex_{n}"), |c| match expense.kind {
            ExpenseKind::Fixed => format!("=opex_amount_{n}"),
            ExpenseKind::Variable => format!("={c}{revenue}*opex_pct_{n}"),
        })?);
    }
    let opex = rows.line("opex", |c| contiguous(&expense_rows, c))?;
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

    let cash_roll = rows.row("check_cash_roll", false, |month, _| {
        let c = month.column;
        format!(
            "={c}{cash}-({}+{c}{change})",
            month.prior(cash, "open_cash")
        )
    })?;
    let gross_profit = rows.line("check_gross_profit", |c| {
        format!("={c}{gross}-({c}{revenue}-{c}{cogs})")
    })?;
    let net_income = rows.line("check_net_income", |c| {
        format!("={c}{net}-({c}{pretax}-{c}{tax})")
    })?;
    // Reconstruct the cash change from receipts and payments independently
    // of the profit and working-capital bridge.
    let direct_cash = rows.row("check_direct_cash", true, |month, _| {
        let c = month.column;
        let prior_ar = month.prior(ar, "open_ar");
        let prior_ap = month.prior(ap, "open_ap");
        let prior_stock = month.prior(stock, "open_inventory");
        format!("={c}{change}-({c}{revenue}-({c}{ar}-{prior_ar})-{c}{cogs}-({c}{stock}-{prior_stock})+({c}{ap}-{prior_ap})-{c}{opex}-{c}{interest}-{c}{tax}-{c}{capex}-{c}{principal})")
    })?;
    let rounding = rows.row("direct_cash_rounding", true, |month, _| {
        let c = month.column;
        // Twice gamma(16) bounds both arithmetic paths. The indirect path
        // uses D&A twice. Scale each term before summing to avoid overflow.
        let current = [
            revenue, cogs, opex, da, da, interest, tax, capex, principal, ar, ap, stock,
        ]
        .map(|row| format!("{c}{row}"));
        let prior = [
            month.prior(ar, "open_ar"),
            month.prior(ap, "open_ap"),
            month.prior(stock, "open_inventory"),
        ];
        let leaves = current
            .into_iter()
            .chain(prior)
            .map(|cell| format!("4E-15*MAX({cell},-{cell})"));
        format!("={}", leaves.collect::<Vec<_>>().join("+"))
    })?;
    let mut checks = vec![
        ("check_cash_roll", cash_roll),
        ("check_gross_profit", gross_profit),
        ("check_net_income", net_income),
        ("check_direct_cash", direct_cash),
    ];
    for (label, total, parts, summed) in [
        ("check_revenue_parts", revenue, channel_rows, false),
        ("check_opex_parts", opex, expense_rows, false),
        ("check_interest_parts", interest, interest_parts, true),
        ("check_principal_parts", principal, principal_parts, true),
    ] {
        if !parts.is_empty() {
            let row = rows.line(label, |c| {
                if summed {
                    format!("={c}{total}-SUM({})", terms(&parts, c, ","))
                } else {
                    format!("={c}{total}-({})", terms(&parts, c, "+"))
                }
            })?;
            checks.push((label, row));
        }
    }
    Ok(Checks {
        rows: checks,
        direct_cash,
        rounding,
    })
}

fn checks_sheet(
    workbook: &mut Workbook,
    columns: &[String],
    checks: Checks,
) -> Result<(), XlsxError> {
    let sheet = workbook.add_worksheet();
    sheet.set_name(SHEETS[2])?.set_formula_result_default("");
    sheet.write_string(0, 0, "Model status")?;
    sheet.write_string(1, 0, "Each difference is the largest absolute monthly value of its check row, less that month's allowance where it has one.")?;
    for (column, heading) in ["Check", "Largest difference", "Tolerance", "Status"]
        .into_iter()
        .enumerate()
    {
        sheet.write_string(2, column as u16, heading)?;
    }
    let last = columns.last().expect("at least one forecast month");
    let span = |sheet: &str, row: u32| format!("'{sheet}'!$B${row}:${last}${row}");
    let helper = 5 + checks.rows.len() as u32;
    sheet.write_string(
        helper - 1,
        0,
        "check_direct_cash less direct_cash_rounding, by month",
    )?;
    for (index, column) in columns.iter().enumerate() {
        let check = format!("'Model'!{column}{}", checks.direct_cash);
        let allowance = format!("'Model'!{column}{}", checks.rounding);
        sheet.write_formula(
            helper - 1,
            index as u16 + 1,
            format!("=MAX({check},-{check})-{allowance}").as_str(),
        )?;
    }
    let mut status = format!("\"All {} checks pass\"", checks.rows.len());
    for (index, (label, check)) in checks.rows.into_iter().enumerate().rev() {
        let row = index as u32 + 4;
        let largest = if check == checks.direct_cash {
            format!("=MAX({})", span("Checks", helper))
        } else {
            let range = span("Model", check);
            format!("=MAX(MAX({range}),-MIN({range}))")
        };
        sheet.write_string(row - 1, 0, label)?;
        sheet.write_formula(row - 1, 1, largest.as_str())?;
        sheet.write_number(row - 1, 2, CHECK_TOLERANCE)?;
        sheet.write_formula(
            row - 1,
            3,
            format!("=IF(B{row}<=C{row},\"OK\",\"FAIL\")").as_str(),
        )?;
        status = format!("IF(D{row}=\"OK\",{status},\"CHECK FAILS: {label}\")");
    }
    sheet.write_formula_with_format(
        0,
        1,
        format!("={status}").as_str(),
        &Format::new().set_bold(),
    )?;
    // 32 stored characters at Calibri 11's seven pixels per digit.
    sheet
        .set_column_width_pixels(0, 224)?
        .set_column_width_pixels(1, 224)?;
    Ok(())
}
