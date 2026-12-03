//! Use the same dated BAS rules and holiday calendar as the Python model.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use chrono::{Datelike, Days, Months, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::capital::check_gap;
use crate::entity::{finite, fraction};
use crate::inputs::{Flow, date, horizon, magnitude, non_null, parse, parse_date, window_week};
use crate::monthly::{month_start, months};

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
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BasPayment {
    pub period_label: String,
    #[serde(deserialize_with = "date")]
    pub nominal_due_date: NaiveDate,
    #[serde(deserialize_with = "date")]
    pub due_date: NaiveDate,
    pub amount: f64,
}

/// GST on sales, GST on purchases and the difference payable or refundable.
#[derive(Debug, Serialize)]
pub struct GstMonth {
    pub output_gst: f64,
    pub input_gst: f64,
    pub net_gst: f64,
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

    pub fn accrue(&self, revenue: f64, purchases: f64) -> Result<GstMonth, String> {
        finite(revenue, "GST-exclusive revenue")?;
        finite(purchases, "GST-exclusive purchases")?;
        let output_gst = revenue * self.gst.taxable_sales_pct * self.rate;
        let input_gst = purchases * self.gst.creditable_purchases_pct * self.rate;
        let net_gst = output_gst - input_gst;
        finite(net_gst, "net GST")?;
        Ok(GstMonth {
            output_gst,
            input_gst,
            net_gst,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MonthlyInput {
    gst: Assumptions,
    #[serde(deserialize_with = "non_null")]
    revenue: BTreeMap<String, f64>,
    #[serde(deserialize_with = "non_null")]
    purchases: BTreeMap<String, f64>,
}

/// Calculate GST on GST-exclusive monthly amounts, before any payment timing.
/// Both series must cover the same consecutive months. Credit adjustments can
/// use negative amounts. The calculation does not round to cents.
pub fn monthly_gst(config: &str) -> Result<BTreeMap<String, GstMonth>, String> {
    let input: MonthlyInput = parse(config)?;
    if input.revenue.keys().ne(input.purchases.keys()) {
        return Err("revenue and purchases must share the same months".into());
    }
    months(&input.revenue, true)?;
    let calendar = Calendar::new(input.gst)?;
    input
        .revenue
        .into_iter()
        .zip(input.purchases.into_values())
        .map(|((month, revenue), purchases)| Ok((month, calendar.accrue(revenue, purchases)?)))
        .collect()
}

/// BAS cash flows in the shape used by the weekly cash forecast.
#[derive(Debug, Default, Serialize)]
pub struct GstFlows {
    pub receipts: Vec<Flow>,
    pub disbursements: Vec<Flow>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WeeklyInput {
    #[serde(deserialize_with = "date")]
    window_start: NaiveDate,
    #[serde(default = "horizon")]
    weeks: usize,
    #[serde(deserialize_with = "non_null")]
    schedule: Vec<BasPayment>,
    #[serde(default, deserialize_with = "non_null")]
    expected_receipt_on: BTreeMap<String, String>,
}

/// Place BAS payments on their effective due dates and refunds on their
/// expected receipt dates. Refunds without a supplied date use the effective
/// due date as a forecast assumption. Rows outside the window are omitted.
pub fn gst_weekly_flows(config: &str) -> Result<GstFlows, String> {
    let input: WeeklyInput = parse(config)?;
    if input.weeks == 0 {
        return Err("weeks must be a whole number of weeks, 1 or more".into());
    }
    let mut unused: BTreeSet<_> = input.expected_receipt_on.keys().collect();
    let mut flows = GstFlows::default();
    for payment in input.schedule {
        finite(payment.amount, "BAS amount")?;
        let refund = payment.amount < 0.0;
        let mut day = payment.due_date;
        if refund && let Some(expected) = input.expected_receipt_on.get(&payment.period_label) {
            unused.remove(&payment.period_label);
            day = parse_date(expected)?;
        }
        if let Some(week) = window_week(day, input.window_start, input.weeks) {
            let target = if refund {
                &mut flows.receipts
            } else {
                &mut flows.disbursements
            };
            target.push(Flow::once(
                format!("BAS {}", payment.period_label),
                payment.amount.abs(),
                week,
            ));
        }
    }
    if !unused.is_empty() {
        let labels: Vec<_> = unused.into_iter().map(String::as_str).collect();
        return Err(format!(
            "expected_receipt_on names periods with no refund in the schedule: {}",
            labels.join(", ")
        ));
    }
    Ok(flows)
}
