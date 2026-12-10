//! Dates and cash flow rows shared by the tax schedules.

use std::{collections::BTreeMap, sync::LazyLock};

use chrono::{Datelike, Days, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::inputs::{Flow, date};

#[derive(Deserialize)]
pub(crate) struct Due {
    month: u32,
    day: u32,
}

impl Due {
    pub fn in_year(&self, year: i32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, self.month, self.day).expect("bundled due date")
    }

    pub fn after(&self, period: NaiveDate) -> NaiveDate {
        self.in_year(period.year() + i32::from(self.month < period.month()))
    }
}

#[derive(Deserialize)]
pub(crate) struct Holidays {
    pub reviewed_from: NaiveDate,
    pub reviewed_until: NaiveDate,
    pub holidays: BTreeMap<NaiveDate, String>,
}

pub(crate) fn holidays() -> &'static Holidays {
    static HOLIDAYS: LazyLock<Holidays> = LazyLock::new(|| {
        yaml_serde::from_str(include_str!("../pyfpa/au/data/public_holidays.yaml"))
            .expect("bundled holiday calendar")
    });
    &HOLIDAYS
}

pub(crate) fn reviewed_holiday(day: NaiveDate) -> Result<Option<&'static str>, String> {
    let calendar = holidays();
    if !(calendar.reviewed_from..=calendar.reviewed_until).contains(&day) {
        return Err(format!("{day} falls outside reviewed holidays"));
    }
    Ok(calendar.holidays.get(&day).map(String::as_str))
}

pub(crate) fn next_business_day(mut day: NaiveDate) -> Result<NaiveDate, String> {
    while day.weekday().number_from_monday() > 5 || holidays().holidays.contains_key(&day) {
        day = day + Days::new(1);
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
    pub nominal_due_date: NaiveDate,
    #[serde(deserialize_with = "date")]
    pub due_date: NaiveDate,
    pub amount: f64,
}

impl TaxPayment {
    pub(crate) fn scheduled(
        period_label: String,
        nominal_due_date: NaiveDate,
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
