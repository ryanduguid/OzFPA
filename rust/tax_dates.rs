//! Dates and cash flow rows shared by the tax schedules.

use std::{collections::BTreeMap, sync::LazyLock};

use jiff::{ToSpan, civil::Date};
use serde::{Deserialize, Serialize};

use crate::inputs::{Flow, date};

#[derive(Deserialize)]
pub(crate) struct Due {
    month: i8,
    day: i8,
}

impl Due {
    pub fn in_year(&self, year: i16) -> Date {
        Date::new(year, self.month, self.day).expect("bundled due date")
    }

    pub fn after(&self, period: Date) -> Date {
        self.in_year(period.year() + i16::from(self.month < period.month()))
    }
}

#[derive(Deserialize)]
pub(crate) struct Holidays {
    pub reviewed_from: Date,
    pub reviewed_until: Date,
    pub holidays: BTreeMap<Date, String>,
}

pub(crate) fn holidays() -> &'static Holidays {
    static HOLIDAYS: LazyLock<Holidays> = LazyLock::new(|| {
        yaml_serde::from_str(include_str!("../pyfpa/au/data/public_holidays.yaml"))
            .expect("bundled holiday calendar")
    });
    &HOLIDAYS
}

pub(crate) fn reviewed_holiday(day: Date) -> Result<Option<&'static str>, String> {
    let calendar = holidays();
    if !(calendar.reviewed_from..=calendar.reviewed_until).contains(&day) {
        return Err(format!("{day} falls outside reviewed holidays"));
    }
    Ok(calendar.holidays.get(&day).map(String::as_str))
}

pub(crate) fn three_weeks_after(day: Date) -> Result<Date, String> {
    crate::calendar::add_days(day, 21)
        .ok_or_else(|| format!("21 days after {day} falls outside reviewed holidays"))
}

pub(crate) fn next_business_day(mut day: Date) -> Result<Date, String> {
    while day.weekday().to_monday_one_offset() > 5 || holidays().holidays.contains_key(&day) {
        day += 1.days();
    }
    reviewed_holiday(day)?;
    Ok(day)
}

/// A scheduled tax payment (positive) or refund (negative).
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaxPayment {
    pub period_label: String,
    #[serde(deserialize_with = "date")]
    pub nominal_due_date: Date,
    #[serde(deserialize_with = "date")]
    pub due_date: Date,
    pub amount: f64,
}

impl TaxPayment {
    pub(crate) fn scheduled(
        period_label: String,
        nominal_due_date: Date,
        amount: f64,
    ) -> Result<Self, String> {
        Ok(Self {
            period_label,
            nominal_due_date,
            due_date: next_business_day(nominal_due_date)?,
            amount,
        })
    }
}

/// Tax cash flows in the shape used by the weekly cash forecast.
#[derive(Debug, Default, Serialize)]
pub struct TaxFlows {
    pub receipts: Vec<Flow>,
    pub disbursements: Vec<Flow>,
}

impl TaxFlows {
    pub(crate) fn post(&mut self, label: String, amount: f64, week: u64) {
        let target = if amount < 0.0 {
            &mut self.receipts
        } else {
            &mut self.disbursements
        };
        target.push(Flow::once(label, amount.abs(), week));
    }
}
