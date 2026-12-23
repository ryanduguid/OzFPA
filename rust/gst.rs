//! Use the same dated BAS rules and holiday calendar as the Python model.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use jiff::{ToSpan, civil::Date};
use serde::{Deserialize, Serialize};

use crate::capital::check_gap;
use crate::entity::{finite, fraction};
use crate::inputs::{date, horizon, magnitude, non_null, parse, parse_date, window_week};
use crate::monthly::{month_start, months};
use crate::tax_dates::Due;
pub use crate::tax_dates::{TaxFlows as GstFlows, TaxPayment as BasPayment};

/// Frequency used to settle an opening BAS balance.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Cycle {
    Monthly,
    #[default]
    Quarterly,
}

impl Cycle {
    pub(crate) fn check_lodgment(self, channel: Channel, december: bool) -> Result<(), String> {
        if (december && !(self == Self::Monthly && channel == Channel::Agent))
            || (self == Self::Monthly && channel != Channel::Original && !december)
        {
            return Err("use the December agent date only for monthly agent lodgment, otherwise use original for monthly BAS".into());
        }
        Ok(())
    }
}

/// The original, online or registered-agent activity statement channel.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    #[default]
    Original,
    Online,
    Agent,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Assumptions {
    bas_cycle: Cycle,
    lodgment_channel: Channel,
    december_agent_date: bool,
    pub taxable_sales_pct: f64,
    pub creditable_purchases_pct: f64,
    pub gst_rate: Option<f64>,
}

impl Default for Assumptions {
    fn default() -> Self {
        Self {
            bas_cycle: Cycle::Quarterly,
            lodgment_channel: Channel::Original,
            december_agent_date: false,
            taxable_sales_pct: 1.0,
            creditable_purchases_pct: 1.0,
            gst_rate: None,
        }
    }
}

#[derive(Deserialize)]
struct Rules {
    reviewed_until: Date,
    gst_rate: f64,
    quarterly_due: BTreeMap<String, Due>,
    monthly_due_day: u32,
    online_concession_days: u64,
    online_concession_quarters: Vec<String>,
    agent_quarterly_due: BTreeMap<String, Date>,
    december_agent_due: Due,
}

fn rules() -> &'static Rules {
    static RULES: LazyLock<Rules> = LazyLock::new(|| {
        yaml_serde::from_str(include_str!("../pyfpa/au/data/gst_bas.yaml"))
            .expect("bundled BAS rules")
    });
    &RULES
}

pub(crate) fn reviewed_until() -> Date {
    rules().reviewed_until
}

pub(crate) fn quarter_label(month: Date) -> String {
    let (year, quarter) = crate::calendar::financial_quarter(month);
    format!("{year}Q{quarter}")
}

// Callers supply the first day of a month, at quarter end for quarterly rules.
pub(crate) fn activity_statement_nominal(
    month: Date,
    cycle: Cycle,
    channel: Channel,
    december_agent_date: bool,
) -> Result<Date, String> {
    let rules = rules();
    if month.last_of_month() > rules.reviewed_until {
        return Err(format!(
            "BAS period {:04}-{:02} exceeds reviewed dates",
            month.year(),
            month.month()
        ));
    }
    let next = month + (1).months();
    if cycle == Cycle::Monthly {
        return Ok(if december_agent_date && month.month() == 12 {
            rules.december_agent_due.after(month)
        } else {
            Date::new(next.year(), next.month(), rules.monthly_due_day as i8)
                .expect("bundled monthly due day")
        });
    }
    if channel == Channel::Agent {
        let key = format!("{:04}-{:02}", month.year(), month.month());
        return rules
            .agent_quarterly_due
            .get(&key)
            .copied()
            .ok_or_else(|| format!("no recorded agent date for {key}"));
    }
    let key = format!("{:02}", month.month());
    let mut day = rules.quarterly_due[&key].after(month);
    if channel == Channel::Online && rules.online_concession_quarters.contains(&key) {
        day += (rules.online_concession_days as i64).days();
    }
    Ok(day)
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
    pending: Vec<f64>,
}

impl Calendar {
    pub fn new(gst: Assumptions) -> Result<Self, String> {
        gst.bas_cycle
            .check_lodgment(gst.lodgment_channel, gst.december_agent_date)?;
        fraction(gst.taxable_sales_pct, "taxable_sales_pct")?;
        fraction(gst.creditable_purchases_pct, "creditable_purchases_pct")?;
        let rate = gst.gst_rate.unwrap_or_else(|| rules().gst_rate);
        magnitude(rate, "gst_rate")?;
        Ok(Self {
            gst,
            rate,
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

    pub fn post(&mut self, month: Date, net: f64) -> Result<Option<BasPayment>, String> {
        finite(net, "net GST")?;
        self.pending.push(net);
        let m = month.month();
        let period_label = if self.gst.bas_cycle == Cycle::Monthly {
            format!("{:04}-{:02}", month.year(), month.month())
        } else {
            if !(m as u8).is_multiple_of(3) {
                return Ok(None);
            }
            quarter_label(month)
        };
        let amount = self.pending.iter().sum::<f64>();
        check_gap(self.pending.drain(..).chain([-amount]), "BAS total")?;
        let nominal = activity_statement_nominal(
            month,
            self.gst.bas_cycle,
            self.gst.lodgment_channel,
            self.gst.december_agent_date,
        )?;
        BasPayment::scheduled(period_label, nominal, amount).map(Some)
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
    schedule(input.net_gst, input.gst)
}

pub(crate) fn schedule(
    net_gst: BTreeMap<String, f64>,
    gst: Assumptions,
) -> Result<Vec<BasPayment>, String> {
    let mut calendar = Calendar::new(gst)?;
    let mut next = None;
    let mut payments = Vec::new();
    for (key, net) in net_gst {
        let month = month_start(&key)?;
        if next.is_some_and(|expected| month != expected) {
            return Err(format!("missing GST month before {key}"));
        }
        next = crate::calendar::add_months(month, 1);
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WeeklyInput {
    #[serde(deserialize_with = "date")]
    window_start: Date,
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
            flows.post(
                format!("BAS {}", payment.period_label),
                payment.amount,
                week,
            );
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
