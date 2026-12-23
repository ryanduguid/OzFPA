use chrono::Datelike;

use crate::gst;
use crate::monthly::month_start;
use crate::payday_super::{self, PaydaySuperKind};
use crate::payg_instalments::{self, instalment_cycle};
use crate::payroll_due::{PaygDueRule, payroll_dates};
use crate::tax_dates::next_business_day;

use super::{
    BAS, COMPANY, FBT_INSTALMENT, FBT_RETURN, INSTALMENT, Input, TaxCash, TaxObligation,
    WITHHOLDING, payroll_citation,
};

fn add_bas_and_payg(input: &mut Input, rows: &mut Vec<TaxObligation>) -> Result<(), String> {
    if let Some(net) = input.bas_net_gst.take() {
        let assumptions = input.gst_assumptions.take().unwrap_or_default();
        for row in gst::schedule(net, assumptions)? {
            rows.push(TaxObligation::new(
                BAS,
                row.period_label,
                row.nominal_due_date,
                row.due_date,
                TaxCash::read(&crate::python_text::float_text(row.amount), true)?,
                gst::reviewed_until(),
            ));
        }
    } else if input.gst_assumptions.is_some() {
        return Err("gst_assumptions requires bas_net_gst".into());
    }
    for entry in std::mem::take(&mut input.payg_withholding) {
        let rule = PaygDueRule {
            withholder: entry.withholder,
            deferred_bas_payer: entry.deferred_bas_payer,
            channel: entry.channel,
            december_agent_date: entry.december_agent_date,
        };
        let nominal = rule.nominal(entry.payday)?;
        rows.push(TaxObligation::new(
            WITHHOLDING,
            entry.payday.to_string(),
            nominal,
            next_business_day(nominal)?,
            entry.amount,
            gst::reviewed_until(),
        ));
    }
    if let Some(spec) = input.payg_instalments.take() {
        for (nominal, row) in payg_instalments::schedule(spec, Some(true))? {
            rows.push(TaxObligation::new(
                INSTALMENT,
                row.quarter,
                nominal,
                row.due_date,
                TaxCash::read(&crate::python_text::float_text(row.amount), false)?,
                gst::reviewed_until(),
            ));
        }
    }
    Ok(())
}

fn add_super_and_payroll(input: &mut Input, rows: &mut Vec<TaxObligation>) -> Result<(), String> {
    let calendar = payday_super::calendar(input.calendar.as_ref())?;
    for entry in std::mem::take(&mut input.payday_super) {
        let d = entry.terms.deadline(calendar)?;
        let mut row = TaxObligation::new(
            ("payday_super", d.source_citation, d.source_url),
            d.payday.to_string(),
            d.due_date,
            d.due_date,
            entry.amount,
            d.as_at,
        );
        row.cash_date = d.resubmitted_on.unwrap_or(d.cash_initiation_date);
        row.statutory_breach_risk = d.statutory_breach_risk;
        row.notes = "Statutory obligation is receipt by the super fund with sufficient allocation information.".into();
        if d.kind == PaydaySuperKind::InitialContribution {
            row.notes
                .push_str(" 20-business-day initial-contribution period applied.");
        }
        if d.rejected_payment {
            row.notes
                .push_str(" Rejected or returned payment does not extend the statutory due date.");
        }
        if !d.later_possible_due_dates.is_empty() {
            row.notes.push_str(&format!(
                " This is the earliest possible due date. It could instead be {}, because the law \
                 does not settle whether every day counted is a business day.",
                payday_super::alternatives(&d.later_possible_due_dates)
            ));
        }
        rows.push(row);
    }
    for entry in std::mem::take(&mut input.payroll_tax) {
        let state = entry.jurisdiction.trim().to_uppercase();
        let citation = payroll_citation(&state)?;
        let (nominal, due, reviewed, url) = payroll_dates(&state, month_start(&entry.month)?)?;
        let mut row = TaxObligation::new(
            ("payroll_tax", citation, url),
            entry.month,
            nominal,
            due,
            entry.amount,
            reviewed,
        );
        row.jurisdiction = state;
        rows.push(row);
    }
    Ok(())
}

fn add_company_tax(input: &mut Input, rows: &mut Vec<TaxObligation>) -> Result<(), String> {
    for entry in std::mem::take(&mut input.company_tax) {
        let year = entry.income_year;
        let (nominal, reviewed) = crate::income_tax::company_date(year, &entry.category)?;
        let label = format!("{}-{:02}", year - 1, year % 100);
        rows.push(TaxObligation::new(
            COMPANY,
            label,
            nominal,
            next_business_day(nominal)?,
            entry.amount,
            reviewed,
        ));
    }
    Ok(())
}

fn add_fbt(input: &mut Input, rows: &mut Vec<TaxObligation>) -> Result<(), String> {
    for entry in std::mem::take(&mut input.fbt_returns) {
        let (nominal, reviewed) = crate::fbt::return_date(entry.fbt_year, entry.channel)?;
        rows.push(TaxObligation::new(
            FBT_RETURN,
            entry.fbt_year.to_string(),
            nominal,
            next_business_day(nominal)?,
            entry.amount,
            reviewed,
        ));
    }
    for entry in std::mem::take(&mut input.fbt_instalments) {
        let month = month_start(&entry.quarter_end)?;
        if !month.month().is_multiple_of(3) {
            return Err("fbt_instalment quarter_end must end a quarter".into());
        }
        let cycle = instalment_cycle(
            entry.deferred_bas_payer,
            entry.channel,
            entry.december_agent_date,
        )?;
        let nominal = gst::activity_statement_nominal(
            month,
            cycle,
            entry.channel,
            entry.december_agent_date,
        )?;
        rows.push(TaxObligation::new(
            FBT_INSTALMENT,
            gst::quarter_label(month),
            nominal,
            next_business_day(nominal)?,
            entry.amount,
            gst::reviewed_until(),
        ));
    }
    Ok(())
}

pub(super) fn obligations(mut input: Input) -> Result<Vec<TaxObligation>, String> {
    let mut rows = Vec::new();
    add_bas_and_payg(&mut input, &mut rows)?;
    add_super_and_payroll(&mut input, &mut rows)?;
    add_company_tax(&mut input, &mut rows)?;
    add_fbt(&mut input, &mut rows)?;
    rows.sort_by(|left, right| left.order().cmp(&right.order()));
    Ok(rows)
}
