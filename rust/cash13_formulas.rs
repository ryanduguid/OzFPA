//! Recalculating Excel formulas and cached values for 13-week cash Forecast sheets.

use rust_xlsxwriter::{Formula, Worksheet, XlsxError, column_number_to_name};

use crate::{Config, Forecast, Week};

use super::workbook_number;

struct DebtCols {
    interest: Option<u16>,
    auto_draws: Option<u16>,
    net: u16,
    ending: u16,
    drawn: u16,
    avail: u16,
    headroom: u16,
}

impl DebtCols {
    fn letters(&self) -> (String, String, String, String) {
        (
            column_number_to_name(self.net),
            column_number_to_name(self.ending),
            column_number_to_name(self.drawn),
            column_number_to_name(self.avail),
        )
    }
}

fn excel_const(value: f64) -> String {
    let clean = workbook_number(value);
    if clean == 0.0 {
        return "0".to_owned();
    }
    format!("{clean}")
}

fn write_formula_cell(
    sheet: &mut Worksheet,
    row: u32,
    col: u16,
    expr: &str,
    cached: f64,
) -> Result<(), XlsxError> {
    sheet.write_formula(row, col, Formula::new(expr).set_result(excel_const(cached)))?;
    Ok(())
}

fn prev_ref(r: u32, col: &str, opening: f64) -> String {
    if r == 2 {
        excel_const(opening)
    } else {
        format!("{col}{}", r - 1)
    }
}

fn write_debt_headers(sheet: &mut Worksheet, first: &Week) -> Result<DebtCols, XlsxError> {
    let mut headers = vec![
        "week",
        "receipts",
        "disbursements",
        "facility_draws",
        "facility_repayments",
    ];
    let mut push = |name| {
        let col = headers.len() as u16;
        headers.push(name);
        col
    };
    let cols = DebtCols {
        interest: first.facility_interest.map(|_| push("facility_interest")),
        auto_draws: first.auto_draws.map(|_| {
            let col = push("auto_draws");
            push("auto_repayments");
            col
        }),
        net: push("net_cash"),
        ending: push("ending_cash"),
        drawn: push("drawn_balance"),
        avail: push("available_facility"),
        headroom: push("headroom"),
    };
    sheet.write_row(0, 0, headers)?;
    Ok(cols)
}

fn write_debt_interest(
    sheet: &mut Worksheet,
    row: u32,
    drawn_l: &str,
    week: &Week,
    cfg: &Config,
    int_col: u16,
) -> Result<String, XlsxError> {
    let r = row + 1;
    let rate = excel_const(cfg.facility_rate.unwrap_or(0.0));
    let base = prev_ref(r, drawn_l, cfg.opening_drawn);
    let cached = week.facility_interest.unwrap_or(0.0);
    write_formula_cell(sheet, row, int_col, &format!("={base}*{rate}/52"), cached)?;
    Ok(format!(
        "=(B{r}-C{r}-{}{r})+(D{r}-E{r})",
        column_number_to_name(int_col)
    ))
}

fn write_debt_row(
    sheet: &mut Worksheet,
    row: u32,
    week: &Week,
    cfg: &Config,
    cols: &DebtCols,
) -> Result<(), XlsxError> {
    let r = row + 1;
    let inputs = [
        week.receipts,
        week.disbursements,
        week.facility_draws.unwrap_or(0.0),
        week.facility_repayments.unwrap_or(0.0),
    ];
    sheet.write_row(row, 1, inputs.map(workbook_number))?;
    if let Some(col) = cols.auto_draws {
        let auto = [week.auto_draws, week.auto_repayments];
        sheet.write_row(row, col, auto.map(|x| workbook_number(x.unwrap_or(0.0))))?;
    }
    let (net_l, end_l, drawn_l, avail_l) = cols.letters();
    let net_expr = match cols.interest {
        Some(int_col) => write_debt_interest(sheet, row, &drawn_l, week, cfg, int_col)?,
        None => format!("=(B{r}-C{r})+(D{r}-E{r})"),
    };
    let end_prev = prev_ref(r, &end_l, cfg.opening_cash);
    let drawn_prev = prev_ref(r, &drawn_l, cfg.opening_drawn);
    let limit = excel_const(cfg.facility_limit.unwrap_or(0.0));
    write_formula_cell(sheet, row, cols.net, &net_expr, week.net_cash)?;
    let end_expr = format!("={end_prev}+{net_l}{r}");
    write_formula_cell(sheet, row, cols.ending, &end_expr, week.ending_cash)?;
    let drawn_expr = format!("={drawn_prev}+D{r}-E{r}");
    let drawn_val = week.drawn_balance.unwrap_or(0.0);
    write_formula_cell(sheet, row, cols.drawn, &drawn_expr, drawn_val)?;
    let avail_expr = format!("={limit}-{drawn_l}{r}");
    let avail_val = week.available_facility.unwrap_or(0.0);
    write_formula_cell(sheet, row, cols.avail, &avail_expr, avail_val)?;
    let head_expr = format!("={end_l}{r}+{avail_l}{r}");
    let head_val = week.headroom.unwrap_or(0.0);
    write_formula_cell(sheet, row, cols.headroom, &head_expr, head_val)
}

fn write_plain_row(
    sheet: &mut Worksheet,
    row: u32,
    week: &Week,
    cfg: &Config,
) -> Result<(), XlsxError> {
    let r = row + 1;
    sheet.write_row(
        row,
        1,
        [week.receipts, week.disbursements].map(workbook_number),
    )?;
    write_formula_cell(sheet, row, 3, &format!("=B{r}-C{r}"), week.net_cash)?;
    let end_prev = prev_ref(r, "E", cfg.opening_cash);
    write_formula_cell(
        sheet,
        row,
        4,
        &format!("={end_prev}+D{r}"),
        week.ending_cash,
    )?;
    if let Some(headroom) = week.headroom {
        let head_expr = format!("=E{r}+{}", excel_const(cfg.facility_limit.unwrap_or(0.0)));
        write_formula_cell(sheet, row, 5, &head_expr, headroom)?;
    }
    Ok(())
}

pub(super) fn forecast_sheet(
    sheet: &mut Worksheet,
    forecast: &Forecast,
    cfg: &Config,
) -> Result<(), XlsxError> {
    sheet.set_name("Forecast")?;
    let first = &forecast.weekly[0];
    let debt_cols = if first.drawn_balance.is_some() {
        Some(write_debt_headers(sheet, first)?)
    } else {
        let mut headers = vec![
            "week",
            "receipts",
            "disbursements",
            "net_cash",
            "ending_cash",
        ];
        if first.headroom.is_some() {
            headers.push("headroom");
        }
        sheet.write_row(0, 0, headers)?;
        None
    };
    // The floor applies to headroom with a facility, otherwise to closing cash.
    let liquidity = match &debt_cols {
        Some(cols) => cols.headroom,
        None => 4 + u16::from(first.headroom.is_some()),
    };
    if cfg.min_liquidity.is_some() {
        sheet.write_string(0, liquidity + 1, "min_liquidity_breach")?;
    }
    for (index, week) in forecast.weekly.iter().enumerate() {
        let row = (index + 1) as u32;
        sheet.write_number(row, 0, week.week as u32)?;
        if let Some(cols) = &debt_cols {
            write_debt_row(sheet, row, week, cfg, cols)?;
        } else {
            write_plain_row(sheet, row, week, cfg)?;
        }
        if let (Some(floor), Some(breach)) = (cfg.min_liquidity, week.min_liquidity_breach) {
            let cell = format!("{}{}", column_number_to_name(liquidity), row + 1);
            let expr = format!("=ROUND({cell},2)<ROUND({},2)", excel_const(floor));
            let result = if breach { "TRUE" } else { "FALSE" };
            sheet.write_formula(row, liquidity + 1, Formula::new(expr).set_result(result))?;
        }
    }
    Ok(())
}
