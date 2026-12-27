//! Named assumptions and their saved Excel formats.

use jiff::civil::Date;
use rust_xlsxwriter::{Format, Workbook, Worksheet, XlsxError, column_number_to_name};

use super::{CHECK_STATUS, INPUT_COLOUR, SHEETS};
use crate::entity::{DebtKind, Entity, ExpenseKind};

fn header(inputs_updated: Option<Date>) -> Result<Worksheet, XlsxError> {
    let mut sheet = Worksheet::new();
    sheet.set_name(SHEETS[0])?.set_formula_result_default("");
    sheet.write_string(0, 0, SHEETS[0])?;
    sheet.write_formula_with_format(0, 1, CHECK_STATUS, &Format::new().set_bold())?;
    sheet.write_string(0, 2, "Inputs last updated")?;
    if let Some(date) = inputs_updated {
        let epoch = Date::new(1899, 12, 30).expect("valid Excel epoch");
        let days = i64::from((date - epoch).get_days());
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
    Ok(sheet)
}

struct Inputs<'a> {
    workbook: &'a mut Workbook,
    sheet: Worksheet,
    next: u32,
}

impl Inputs<'_> {
    fn write(&mut self, name: &str, values: &[f64], format: &Format) -> Result<u32, XlsxError> {
        let row = self.next;
        self.next += 1;
        self.sheet.write_string(row - 1, 0, name)?;
        for (index, value) in values.iter().enumerate() {
            self.sheet
                .write_number_with_format(row - 1, index as u16 + 1, *value, format)?;
        }
        let mut range = format!("'Assumptions'!$B${row}");
        if values.len() > 1 {
            let last = column_number_to_name(values.len() as u16);
            range.push_str(&format!(":${last}${row}"));
        }
        self.workbook.define_name(name, &range)?;
        Ok(row)
    }

    fn operations(
        &mut self,
        cfg: &Entity,
        blue: &Format,
        money: &Format,
        percentage: &Format,
    ) -> Result<Vec<u32>, XlsxError> {
        let mut season_rows = Vec::with_capacity(cfg.channels.len());
        for (index, ch) in cfg.channels.iter().enumerate() {
            let n = index + 1;
            self.write(&format!("rev_annual_ch{n}"), &[ch.annual_revenue], money)?;
            self.write(&format!("growth_ch{n}"), &[ch.growth_rate], percentage)?;
            self.write(&format!("cogs_pct_ch{n}"), &[ch.cogs_pct], percentage)?;
            season_rows.push(self.write(&format!("seasonality_ch{n}"), &ch.seasonality, blue)?);
        }
        for (index, expense) in cfg.opex.iter().enumerate() {
            let n = index + 1;
            match expense.kind {
                ExpenseKind::Fixed => {
                    let row = self.write(
                        &format!("opex_amount_{n}"),
                        &[expense.monthly_amount],
                        money,
                    )?;
                    if expense.escalation_rate != 0.0 {
                        self.write(
                            &format!("opex_escalation_{n}"),
                            &[expense.escalation_rate],
                            percentage,
                        )?;
                    }
                    row
                }
                ExpenseKind::Variable => self.write(
                    &format!("opex_pct_{n}"),
                    &[expense.pct_of_revenue],
                    percentage,
                )?,
            };
        }

        Ok(season_rows)
    }
}

pub(super) fn assumptions(
    workbook: &mut Workbook,
    cfg: &Entity,
    [dso, dio, dpo]: [f64; 3],
    inputs_updated: Option<Date>,
) -> Result<Vec<u32>, XlsxError> {
    let mut inputs = Inputs {
        workbook,
        sheet: header(inputs_updated)?,
        next: 2,
    };
    let blue = Format::new().set_font_color(INPUT_COLOUR);
    let money = blue.clone().set_num_format("#,##0");
    let percentage = blue.clone().set_num_format("0.0%");
    let day = blue.clone().set_num_format("0.0");
    let season_rows = inputs.operations(cfg, &blue, &money, &percentage)?;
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
        inputs.write(name, &[value], format)?;
    }
    for (index, debt) in cfg.debt.iter().enumerate() {
        let n = index + 1;
        inputs.write(&format!("debt_open_{n}"), &[debt.balance], &money)?;
        inputs.write(&format!("debt_rate_{n}"), &[debt.annual_rate], &percentage)?;
        if matches!(debt.kind, DebtKind::TermLoan) {
            inputs.write(&format!("debt_prin_{n}"), &[debt.monthly_principal], &money)?;
        }
    }

    inputs.workbook.push_worksheet(inputs.sheet);
    Ok(season_rows)
}
