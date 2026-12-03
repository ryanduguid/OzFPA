//! Use the same dated BAS rules and holiday calendar as the Python model.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use chrono::{Datelike, Days, Months, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::capital::check_gap;
use crate::entity::{finite, fraction};
use crate::inputs::{magnitude, parse};
use crate::monthly::month_start;

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Cycle {
    Monthly,
    #[default]
    Quarterly,
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Channel {
    #[default]
    Original,
    Online,
    Agent,
}

fn whole() -> f64 {
    1.0
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Assumptions {
    #[serde(default)]
    bas_cycle: Cycle,
    #[serde(default)]
    lodgment_channel: Channel,
    #[serde(default)]
    december_agent_date: bool,
    #[serde(default = "whole")]
    pub taxable_sales_pct: f64,
    #[serde(default = "whole")]
    pub creditable_purchases_pct: f64,
    pub gst_rate: Option<f64>,
}

#[derive(Deserialize)]
struct Due {
    month: u32,
    day: u32,
}

impl Due {
    fn after(&self, period: NaiveDate) -> NaiveDate {
        let year = period.year() + i32::from(self.month < period.month());
        NaiveDate::from_ymd_opt(year, self.month, self.day).expect("bundled BAS date")
    }
}

#[derive(Deserialize)]
struct Rules {
    reviewed_until: NaiveDate,
    gst_rate: f64,
    quarterly_due: BTreeMap<String, Due>,
    monthly_due_day: u32,
    online_concession_days: u64,
    online_concession_quarters: Vec<String>,
    agent_quarterly_due: BTreeMap<String, NaiveDate>,
    december_agent_due: Due,
}

#[derive(Deserialize)]
struct Holidays {
    reviewed_from: NaiveDate,
    reviewed_until: NaiveDate,
    holidays: BTreeMap<NaiveDate, String>,
}

/// A payment (positive) or refund (negative) for a completed BAS period.
#[derive(Debug, Serialize)]
pub struct BasPayment {
    pub period_label: String,
    pub nominal_due_date: NaiveDate,
    pub due_date: NaiveDate,
    pub amount: f64,
}

pub(crate) struct Calendar {
    pub gst: Assumptions,
    pub rate: f64,
    rules: &'static Rules,
    holidays: &'static Holidays,
    pending: Vec<f64>,
}

impl Calendar {
    pub fn new(gst: Assumptions) -> Result<Self, String> {
        let monthly = gst.bas_cycle == Cycle::Monthly;
        if (gst.december_agent_date && !(monthly && gst.lodgment_channel == Channel::Agent))
            || (monthly && gst.lodgment_channel != Channel::Original && !gst.december_agent_date)
        {
            return Err("use the December agent date only for monthly agent lodgment, otherwise use original for monthly BAS".into());
        }
        fraction(gst.taxable_sales_pct, "taxable_sales_pct")?;
        fraction(gst.creditable_purchases_pct, "creditable_purchases_pct")?;
        static RULES: LazyLock<Rules> = LazyLock::new(|| {
            yaml_serde::from_str(include_str!("../pyfpa/au/data/gst_bas.yaml"))
                .expect("bundled BAS rules")
        });
        static HOLIDAYS: LazyLock<Holidays> = LazyLock::new(|| {
            yaml_serde::from_str(include_str!("../pyfpa/au/data/public_holidays.yaml"))
                .expect("bundled holiday calendar")
        });
        let rate = gst.gst_rate.unwrap_or(RULES.gst_rate);
        magnitude(rate, "gst_rate")?;
        Ok(Self {
            gst,
            rate,
            rules: &RULES,
            holidays: &HOLIDAYS,
            pending: Vec::with_capacity(3),
        })
    }

    fn nominal(&self, month: NaiveDate) -> Result<NaiveDate, String> {
        let next = month + Months::new(1);
        if next - Days::new(1) > self.rules.reviewed_until {
            return Err(format!(
                "BAS period {} exceeds reviewed dates",
                month.format("%Y-%m")
            ));
        }
        if self.gst.bas_cycle == Cycle::Monthly {
            return Ok(if self.gst.december_agent_date && month.month() == 12 {
                self.rules.december_agent_due.after(month)
            } else {
                next.with_day(self.rules.monthly_due_day)
                    .expect("bundled monthly due day")
            });
        }
        if self.gst.lodgment_channel == Channel::Agent {
            let key = month.format("%Y-%m").to_string();
            return self
                .rules
                .agent_quarterly_due
                .get(&key)
                .copied()
                .ok_or_else(|| format!("no recorded agent date for {key}"));
        }
        let key = month.format("%m").to_string();
        let mut day = self.rules.quarterly_due[&key].after(month);
        if self.gst.lodgment_channel == Channel::Online
            && self.rules.online_concession_quarters.contains(&key)
        {
            day = day + Days::new(self.rules.online_concession_days);
        }
        Ok(day)
    }

    pub fn post(&mut self, month: NaiveDate, net: f64) -> Result<Option<BasPayment>, String> {
        finite(net, "net GST")?;
        self.pending.push(net);
        let m = month.month();
        let period_label = if self.gst.bas_cycle == Cycle::Monthly {
            month.format("%Y-%m").to_string()
        } else {
            if !m.is_multiple_of(3) {
                return Ok(None);
            }
            let year = month.year() + i32::from(m > 6);
            format!("{year}Q{}", (m + 5) % 12 / 3 + 1)
        };
        let amount = self.pending.iter().sum::<f64>();
        check_gap(self.pending.drain(..).chain([-amount]), "BAS total")?;
        let nominal_due_date = self.nominal(month)?;
        let mut due_date = nominal_due_date;
        while due_date.weekday().number_from_monday() > 5
            || self.holidays.holidays.contains_key(&due_date)
        {
            due_date = due_date + Days::new(1);
        }
        if !(self.holidays.reviewed_from..=self.holidays.reviewed_until).contains(&due_date) {
            return Err(format!("{due_date} falls outside reviewed holidays"));
        }
        Ok(Some(BasPayment {
            period_label,
            nominal_due_date,
            due_date,
            amount,
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    gst: Assumptions,
    net_gst: BTreeMap<String, f64>,
}

/// Schedule a consecutive monthly net GST series. An unfinished quarter
/// remains outstanding. All dates are limited by the bundled review periods.
pub fn bas_schedule(config: &str) -> Result<Vec<BasPayment>, String> {
    let input: Input = parse(config)?;
    let mut calendar = Calendar::new(input.gst)?;
    let mut next = None;
    let mut payments = Vec::new();
    for (key, net) in input.net_gst {
        let month = month_start(&key)?;
        if next.is_some_and(|expected| month != expected) {
            return Err(format!("missing GST month before {key}"));
        }
        next = Some(month + Months::new(1));
        if let Some(payment) = calendar.post(month, net)? {
            payments.push(payment);
        }
    }
    Ok(payments)
}
