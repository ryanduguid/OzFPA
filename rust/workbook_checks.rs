//! Reconcile monthly totals and write each check’s largest difference.

use super::{
    CHECK_TOLERANCE, CashFlow, Checks, Income, ModelRows, Month, Operations, SHEETS, terms,
};
use rust_xlsxwriter::{Format, Workbook, Worksheet, XlsxError};

fn rounding_allowance(month: Month<'_>, current: [u32; 12], [ar, ap, stock]: [u32; 3]) -> String {
    let c = month.column;
    // Twice gamma(16) bounds both arithmetic paths. The indirect path
    // uses D&A twice. Scale each term before summing to avoid overflow.
    let current = current.map(|row| format!("{c}{row}"));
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
}

fn direct_cash_check(
    rows: &mut ModelRows<'_>,
    operations: &Operations,
    income: &Income,
    flow: &CashFlow,
) -> Result<(u32, u32), XlsxError> {
    let Operations {
        revenue,
        cogs,
        opex,
        ..
    } = *operations;
    let Income {
        da,
        interest,
        tax,
        principal,
        ..
    } = *income;
    let CashFlow {
        ar,
        ap,
        stock,
        capex,
        change,
        ..
    } = *flow;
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
        rounding_allowance(
            month,
            [
                revenue, cogs, opex, da, da, interest, tax, capex, principal, ar, ap, stock,
            ],
            [ar, ap, stock],
        )
    })?;
    Ok((direct_cash, rounding))
}

fn check_components(
    rows: &mut ModelRows<'_>,
    checks: &mut Vec<(&'static str, u32)>,
    operations: Operations,
    income: Income,
) -> Result<(), XlsxError> {
    for (label, total, parts, summed) in [
        (
            "check_revenue_parts",
            operations.revenue,
            operations.channel_rows,
            false,
        ),
        (
            "check_opex_parts",
            operations.opex,
            operations.expense_rows,
            false,
        ),
        (
            "check_interest_parts",
            income.interest,
            income.interest_parts,
            true,
        ),
        (
            "check_principal_parts",
            income.principal,
            income.principal_parts,
            true,
        ),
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
    Ok(())
}

pub(super) fn evaluate(
    rows: &mut ModelRows<'_>,
    operations: Operations,
    income: Income,
    flow: CashFlow,
) -> Result<Checks, XlsxError> {
    let Operations {
        gross,
        revenue,
        cogs,
        ..
    } = operations;
    let Income {
        net, pretax, tax, ..
    } = income;
    let CashFlow { cash, change, .. } = flow;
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
    let (direct_cash, rounding) = direct_cash_check(rows, &operations, &income, &flow)?;
    let mut checks = vec![
        ("check_cash_roll", cash_roll),
        ("check_gross_profit", gross_profit),
        ("check_net_income", net_income),
        ("check_direct_cash", direct_cash),
    ];
    check_components(rows, &mut checks, operations, income)?;
    Ok(Checks {
        rows: checks,
        direct_cash,
        rounding,
    })
}

fn direct_cash_allowance(
    sheet: &mut Worksheet,
    columns: &[String],
    checks: &Checks,
) -> Result<u32, XlsxError> {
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
    Ok(helper)
}

fn header(sheet: &mut Worksheet) -> Result<(), XlsxError> {
    sheet.set_name(SHEETS[2])?.set_formula_result_default("");
    sheet.write_string(0, 0, "Model status")?;
    sheet.write_string(1, 0, "Each difference is the largest absolute monthly value of its check row, less that month's allowance where it has one.")?;
    for (column, heading) in ["Check", "Largest difference", "Tolerance", "Status"]
        .into_iter()
        .enumerate()
    {
        sheet.write_string(2, column as u16, heading)?;
    }
    Ok(())
}

pub(super) fn write(
    workbook: &mut Workbook,
    columns: &[String],
    checks: Checks,
) -> Result<(), XlsxError> {
    let sheet = workbook.add_worksheet();
    header(sheet)?;
    let last = columns.last().expect("at least one forecast month");
    let span = |sheet: &str, row: u32| format!("'{sheet}'!$B${row}:${last}${row}");
    let helper = direct_cash_allowance(sheet, columns, &checks)?;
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
