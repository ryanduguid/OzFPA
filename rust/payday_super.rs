//! Separate the fund receipt deadline from the day cash leaves the employer.

use std::sync::LazyLock;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::inputs::{date, iso_date, parse};
use crate::payroll_due::{PayrollBusinessCalendar, PayrollHolidayCalendar, super_dates};
use crate::tax_dates::holidays;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PaydaySuperKind {
    #[default]
    Usual,
    InitialContribution,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Terms {
    #[serde(deserialize_with = "date")]
    payday: NaiveDate,
    #[serde(default)]
    kind: PaydaySuperKind,
    #[serde(default)]
    clearing_house_business_days: u32,
    #[serde(default)]
    rejected_payment: bool,
    #[serde(default, deserialize_with = "iso_date")]
    returned_on: Option<NaiveDate>,
    #[serde(default, deserialize_with = "iso_date")]
    resubmitted_on: Option<NaiveDate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    calendar: Option<PayrollHolidayCalendar>,
    #[serde(flatten)]
    terms: Terms,
}

/// A rejected payment keeps its original deadline. An unresolved return
/// has no expected receipt and is always flagged.
#[derive(Debug, Serialize)]
pub struct PaydaySuperDeadline {
    pub payday: NaiveDate,
    pub kind: PaydaySuperKind,
    pub due_date: NaiveDate,
    pub cash_initiation_date: NaiveDate,
    pub business_days: u32,
    pub receipt_requirement: &'static str,
    pub rejected_payment: bool,
    pub returned_on: Option<NaiveDate>,
    pub resubmitted_on: Option<NaiveDate>,
    pub expected_receipt_date: Option<NaiveDate>,
    pub statutory_breach_risk: bool,
    pub as_at: NaiveDate,
    pub source_citation: &'static str,
    pub source_url: &'static str,
}

pub(crate) fn calendar(
    custom: Option<&PayrollHolidayCalendar>,
) -> Result<&PayrollHolidayCalendar, String> {
    static NATIONAL: LazyLock<PayrollHolidayCalendar> = LazyLock::new(|| {
        let dates = holidays();
        PayrollHolidayCalendar {
            reviewed_from: dates.reviewed_from,
            reviewed_until: dates.reviewed_until,
            holidays: dates.holidays.keys().copied().collect(),
        }
    });
    let calendar = custom.unwrap_or(&NATIONAL);
    calendar.validate()?;
    Ok(calendar)
}

impl Terms {
    pub(crate) fn scheduled(
        payday: NaiveDate,
        kind: PaydaySuperKind,
        clearing_house_business_days: u32,
    ) -> Self {
        Self {
            payday,
            kind,
            clearing_house_business_days,
            rejected_payment: false,
            returned_on: None,
            resubmitted_on: None,
        }
    }

    fn validate_rejection(&self) -> Result<(), String> {
        if !self.rejected_payment && (self.returned_on.is_some() || self.resubmitted_on.is_some()) {
            return Err("returned_on and resubmitted_on require rejected_payment".into());
        }
        if self.returned_on.is_some_and(|day| day < self.payday)
            || self
                .resubmitted_on
                .is_some_and(|day| day < self.returned_on.unwrap_or(self.payday))
        {
            return Err("payday, return and resubmission must be in order".into());
        }
        Ok(())
    }

    pub(crate) fn deadline(
        self,
        calendar: &PayrollHolidayCalendar,
    ) -> Result<PaydaySuperDeadline, String> {
        self.validate_rejection()?;
        let Self {
            payday,
            kind,
            clearing_house_business_days: lag,
            rejected_payment,
            returned_on,
            resubmitted_on,
        } = self;
        let (due_date, business_days, as_at) = super_dates(
            payday,
            calendar,
            kind == PaydaySuperKind::InitialContribution,
        )?;
        let cash_initiation_date = initiation_date(due_date, payday, lag, calendar)?;
        let start = if rejected_payment {
            resubmitted_on
        } else {
            Some(cash_initiation_date)
        };
        let expected_receipt_date = start
            .map(|day| calendar.add_business_days(day, lag))
            .transpose()?;
        if let Some(day) = expected_receipt_date {
            calendar.check_horizon(day)?;
        }
        let (source_citation, source_url) = super_source(business_days);
        Ok(PaydaySuperDeadline {
            payday,
            kind,
            due_date,
            cash_initiation_date,
            business_days,
            receipt_requirement: "fund_receipt_with_allocation_info",
            rejected_payment,
            returned_on,
            resubmitted_on,
            expected_receipt_date,
            statutory_breach_risk: expected_receipt_date.is_none_or(|day| day > due_date),
            as_at,
            source_citation,
            source_url,
        })
    }
}

fn initiation_date(
    due_date: NaiveDate,
    payday: NaiveDate,
    lag: u32,
    calendar: &PayrollHolidayCalendar,
) -> Result<NaiveDate, String> {
    let mut day = due_date;
    let mut remaining = lag;
    while remaining > 0 && day > payday {
        day = day.pred_opt().ok_or("cash date outside calendar")?;
        if calendar.is_business_day(day)? {
            remaining -= 1;
        }
    }
    Ok(day)
}

fn super_source(business_days: u32) -> (&'static str, &'static str) {
    if business_days == 0 {
        (
            "Superannuation Guarantee (Administration) Act 1992 s 23 & s 46 (quarterly regime)",
            "https://www.ato.gov.au/businesses-and-organisations/super-for-employers/quarterly-super-to-30-june-2026/paying-super-contributions/super-payment-due-dates",
        )
    } else {
        (
            "Superannuation Guarantee (Administration) Act 1992 s 6(1) (Payday Super); fund receipt with sufficient allocation information",
            "https://www.ato.gov.au/businesses-and-organisations/super-for-employers/paying-super-on-payday/payment-deadlines-for-payday-super",
        )
    }
}

/// Estimate the receipt date using the bundled holidays or a supplied
/// reviewed calendar. The caller identifies initial contributions.
pub fn payday_super_deadline(config: &str) -> Result<PaydaySuperDeadline, String> {
    let request: Request = parse(config)?;
    request.terms.deadline(calendar(request.calendar.as_ref())?)
}
