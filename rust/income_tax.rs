//! Income tax payment dates for the recorded program and caller-supplied dates.

use std::{collections::BTreeMap, sync::LazyLock};

use jiff::civil::Date;
use serde::Deserialize;

use crate::inputs::{date, iso_date, magnitude, parse};
use crate::tax_dates::{TaxPayment, next_business_day};

type Program = BTreeMap<i32, BTreeMap<String, Date>>;

#[derive(Deserialize)]
struct CompanyDates {
    reviewed_until: Date,
    payment_due: Program,
}

#[derive(Deserialize)]
struct Staggered {
    lodged_by: Date,
    pay_on: Date,
}

#[derive(Deserialize)]
struct IndividualDates {
    lodgment_due: Program,
    staggered_payment_15_may: BTreeMap<i32, Vec<Staggered>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompanyInput {
    income_year: i32,
    amount: f64,
    category: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IndividualInput {
    income_year: i32,
    amount: f64,
    category: String,
    #[serde(deserialize_with = "date")]
    lodged_on: Date,
    #[serde(default, deserialize_with = "iso_date")]
    notice_given_on: Option<Date>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DatedInput {
    income_year: i32,
    amount: f64,
    #[serde(deserialize_with = "date")]
    nominal_due_date: Date,
}

fn payment(year: i32, amount: f64, nominal: Date) -> Result<Vec<TaxPayment>, String> {
    if !(1..=9999).contains(&year) {
        return Err("income_year must be in years 1 to 9999".into());
    }
    magnitude(amount, "income tax payment")?;
    let label = format!("{}-{:02}", year - 1, year % 100);
    Ok(vec![TaxPayment::scheduled(label, nominal, amount)?])
}

fn program_date(program: &Program, year: i32, category: &str) -> Result<Date, String> {
    program
        .get(&year)
        .ok_or_else(|| {
            format!("no tax date is recorded for the income year ending 30 June {year}")
        })?
        .get(category)
        .copied()
        .ok_or_else(|| format!("unknown income tax category {category}"))
}

/// Schedule the caller's company income tax amount using the recorded payment
/// date for the category and income year.
pub fn company_tax_schedule(config: &str) -> Result<Vec<TaxPayment>, String> {
    let input: CompanyInput = parse(config)?;
    let (nominal, _) = company_date(input.income_year, &input.category)?;
    payment(input.income_year, input.amount, nominal)
}

pub(crate) fn company_date(year: i32, category: &str) -> Result<(Date, Date), String> {
    static DATES: LazyLock<CompanyDates> = LazyLock::new(|| {
        yaml_serde::from_str(include_str!("../pyfpa/au/data/company_tax.yaml"))
            .expect("bundled company income tax dates")
    });
    Ok((
        program_date(&DATES.payment_due, year, category)?,
        DATES.reviewed_until,
    ))
}

/// Schedule the caller's individual or trust income tax amount using the
/// recorded lodgment program. Use the issue date for a timely self-lodger and
/// the deemed receipt date for a timely agent lodgment outside the 15 May
/// schedule. The caller selects the category.
pub fn individual_trust_tax_schedule(config: &str) -> Result<Vec<TaxPayment>, String> {
    let input: IndividualInput = parse(config)?;
    static DATES: LazyLock<IndividualDates> = LazyLock::new(|| {
        yaml_serde::from_str(include_str!("../pyfpa/au/data/individual_trust_tax.yaml"))
            .expect("bundled individual and trust income tax dates")
    });
    let lodgment = program_date(&DATES.lodgment_due, input.income_year, &input.category)?;
    let nominal = if input.category == "due_15_may" {
        if input.notice_given_on.is_some() {
            return Err(
                "use the staggered payment schedule or supply the payment date on the notice"
                    .into(),
            );
        }
        DATES.staggered_payment_15_may[&input.income_year]
            .iter()
            .find(|row| input.lodged_on <= row.lodged_by)
            .map(|row| row.pay_on)
            .ok_or("the return was lodged after the last staggered payment date")?
    } else {
        let base = match input.notice_given_on {
            Some(notice) if input.lodged_on <= next_business_day(lodgment)? => lodgment.max(notice),
            _ => lodgment,
        };
        crate::calendar::add_days(base, 21).ok_or("income tax due date is outside the calendar")?
    };
    payment(input.income_year, input.amount, nominal)
}

/// Schedule an income tax payment with a nominal date supplied by the caller.
pub fn income_tax_payment(config: &str) -> Result<Vec<TaxPayment>, String> {
    let input: DatedInput = parse(config)?;
    payment(input.income_year, input.amount, input.nominal_due_date)
}
