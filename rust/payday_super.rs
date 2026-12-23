//! Separate the fund receipt deadline from the day cash leaves the employer.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::inputs::{date, iso_date, parse};
use crate::payroll_due::{
    PayrollBusinessCalendar, PayrollHolidayCalendar, super_dates, unresolved_business_days,
};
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
///
/// `due_date` is the earliest date the law could require, and the cash and
/// breach fields follow it. `later_possible_due_dates` is empty when the law
/// settles the date or the caller supplied the calendar.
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
    pub later_possible_due_dates: Vec<NaiveDate>,
}

/// Holidays for super, with the days whose status the law does not settle.
/// `dates` counts those days as business days, which gives the earliest due date.
#[derive(Clone, Copy)]
pub(crate) struct SuperCalendar<'a> {
    pub(crate) dates: &'a PayrollHolidayCalendar,
    unresolved: Option<&'a BTreeMap<NaiveDate, String>>,
}

impl SuperCalendar<'_> {
    pub(crate) fn unresolved_days(&self) -> u32 {
        self.unresolved
            .map_or(0, |days| u32::try_from(days.len()).expect("a short list"))
    }

    /// Every date the `count`th business day after `day` could be, earliest first.
    fn possible_dates(&self, mut day: NaiveDate, count: u32) -> Result<Vec<NaiveDate>, String> {
        let mut dates = Vec::new();
        // Business days still to count, under each reading of the unresolved days.
        let mut remaining = BTreeSet::from([count]);
        while !remaining.is_empty() {
            day = day
                .succ_opt()
                .ok_or("super due date is outside the calendar")?;
            if !self.dates.is_business_day(day)? {
                continue;
            }
            let mut counted: BTreeSet<_> = remaining.iter().map(|left| left - 1).collect();
            if counted.remove(&0) {
                dates.push(day);
            }
            if self.unresolved.is_some_and(|days| days.contains_key(&day)) {
                remaining.append(&mut counted);
            } else {
                remaining = counted;
            }
        }
        Ok(dates)
    }
}

pub(crate) fn calendar(
    custom: Option<&PayrollHolidayCalendar>,
) -> Result<SuperCalendar<'_>, String> {
    static NATIONAL: LazyLock<PayrollHolidayCalendar> = LazyLock::new(|| {
        let dates = holidays();
        PayrollHolidayCalendar {
            reviewed_from: dates.reviewed_from,
            reviewed_until: dates.reviewed_until,
            holidays: dates
                .holidays
                .keys()
                .filter(|day| !unresolved_business_days().contains_key(day))
                .copied()
                .collect(),
        }
    });
    let dates = custom.unwrap_or(&NATIONAL);
    dates.validate()?;
    Ok(SuperCalendar {
        dates,
        unresolved: custom.is_none().then(unresolved_business_days),
    })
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
        super_calendar: SuperCalendar<'_>,
    ) -> Result<PaydaySuperDeadline, String> {
        self.validate_rejection()?;
        let calendar = super_calendar.dates;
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
        let later_possible_due_dates = if business_days == 0 {
            Vec::new()
        } else {
            super_calendar
                .possible_dates(payday, business_days)?
                .split_off(1)
        };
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
            later_possible_due_dates,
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

/// Join later possible dates for a note: `2027-01-04 or 2027-01-05`.
pub(crate) fn alternatives(dates: &[NaiveDate]) -> String {
    let dates: Vec<_> = dates.iter().map(NaiveDate::to_string).collect();
    dates.join(" or ")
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
