//! Fringe benefits tax cash flows from the annual return.

use std::sync::LazyLock;

use chrono::NaiveDate;
use serde::Deserialize;

use crate::entity::finite;
use crate::gst::Channel;
use crate::inputs::{date, horizon, iso_date, non_null, parse, window_week};
use crate::tax_dates::{Due, TaxFlows, TaxPayment};

#[derive(Deserialize)]
struct Rules {
    reviewed_until: NaiveDate,
    return_due: Due,
    agent_due: Due,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    fbt_year: i32,
    amount: f64,
    #[serde(default)]
    channel: Channel,
}

/// Schedule the caller's payment or refund for the FBT year ending 31 March.
/// The caller chooses the applicable lodgment channel.
pub fn fbt_schedule(config: &str) -> Result<Vec<TaxPayment>, String> {
    let input: Input = parse(config)?;
    finite(input.amount, "FBT amount")?;
    let (nominal, _) = return_date(input.fbt_year, input.channel)?;
    Ok(vec![TaxPayment::scheduled(
        input.fbt_year.to_string(),
        nominal,
        input.amount,
    )?])
}

pub(crate) fn return_date(year: i32, channel: Channel) -> Result<(NaiveDate, NaiveDate), String> {
    if !(1..=9999).contains(&year) {
        return Err("fbt_year must be in years 1 to 9999".into());
    }
    static RULES: LazyLock<Rules> = LazyLock::new(|| {
        yaml_serde::from_str(include_str!("../pyfpa/au/data/fbt.yaml")).expect("bundled FBT rules")
    });
    let year_end = NaiveDate::from_ymd_opt(year, 3, 31).expect("checked year");
    if year_end > RULES.reviewed_until {
        return Err(format!("FBT year {year} exceeds reviewed dates"));
    }
    let rule = if channel == Channel::Agent {
        &RULES.agent_due
    } else {
        &RULES.return_due
    };
    Ok((rule.in_year(year), RULES.reviewed_until))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WeeklyInput {
    #[serde(deserialize_with = "date")]
    window_start: NaiveDate,
    #[serde(default = "horizon")]
    weeks: usize,
    #[serde(deserialize_with = "non_null")]
    schedule: Vec<TaxPayment>,
    #[serde(default, deserialize_with = "iso_date")]
    expected_receipt_on: Option<NaiveDate>,
}

/// Place FBT payments on their due dates. Refunds enter the weekly forecast
/// only when the caller supplies an expected receipt date.
pub fn fbt_weekly_flows(config: &str) -> Result<TaxFlows, String> {
    let input: WeeklyInput = parse(config)?;
    if input.weeks == 0 {
        return Err("weeks must be a whole number of weeks, 1 or more".into());
    }
    let mut flows = TaxFlows::default();
    for row in input.schedule {
        finite(row.amount, "FBT amount")?;
        let day = if row.amount < 0.0 {
            let Some(day) = input.expected_receipt_on else {
                continue;
            };
            day
        } else {
            row.due_date
        };
        if let Some(week) = window_week(day, input.window_start, input.weeks) {
            flows.post(format!("FBT {}", row.period_label), row.amount, week);
        }
    }
    Ok(flows)
}
