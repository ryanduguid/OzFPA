//! Quarterly PAYG instalments from forecast income or dated notices.

use std::collections::BTreeMap;

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::capital::precise_sum;
use crate::entity::fraction;
use crate::gst::{Channel, Cycle, activity_statement_nominal, quarter_label};
use crate::inputs::{date, magnitude, non_null, parse};
use crate::monthly::{month_start, months};
use crate::tax_dates::next_business_day;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Notice {
    amount: f64,
    #[serde(deserialize_with = "date")]
    notified_on: Date,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    #[serde(deserialize_with = "non_null")]
    instalment_income: BTreeMap<String, f64>,
    #[serde(default, deserialize_with = "non_null")]
    deferred_bas_payer: Option<bool>,
    rate: Option<f64>,
    notified_amounts: Option<BTreeMap<String, Notice>>,
    #[serde(default)]
    channel: Channel,
    #[serde(default)]
    december_agent_date: bool,
}

/// An instalment for a completed income-year quarter.
#[derive(Debug, Serialize)]
pub struct PaygInstalment {
    pub quarter: String,
    pub due_date: Date,
    pub amount: f64,
}

/// Schedule PAYG instalments for consecutive monthly income starting at the
/// beginning of a quarter. Supply either a rate or an amount and notice date
/// for every completed quarter. Amounts and lodgment eligibility come from
/// the caller.
pub fn payg_instalment_schedule(config: &str) -> Result<Vec<PaygInstalment>, String> {
    Ok(schedule(parse(config)?, None)?
        .into_iter()
        .map(|(_, row)| row)
        .collect())
}

pub(crate) fn instalment_cycle(
    deferred: bool,
    channel: Channel,
    december: bool,
) -> Result<Cycle, String> {
    if december && (deferred || channel != Channel::Agent) {
        return Err(
            "the December agent date requires agent lodgment and a non-deferred BAS payer".into(),
        );
    }
    if channel != Channel::Original && !deferred && !december {
        return Err(
            "a lodgment channel applies only to a deferred BAS payer, or with december_agent_date"
                .into(),
        );
    }
    Ok(if deferred {
        Cycle::Quarterly
    } else {
        Cycle::Monthly
    })
}

fn quarter_instalment(
    key: &str,
    month: Date,
    income: [f64; 3],
    cycle: Cycle,
    input: &Input,
    notices: &mut BTreeMap<String, Notice>,
) -> Result<(Date, PaygInstalment), String> {
    let mut nominal =
        activity_statement_nominal(month, cycle, input.channel, input.december_agent_date)?;
    let mut due_date = next_business_day(nominal)?;
    let amount = if let Some(rate) = input.rate {
        rate * precise_sum(income, "quarterly instalment income")?
    } else {
        let notice = notices.remove(key).ok_or_else(|| {
            format!("notified_amounts has no amount for the quarter ending {key}")
        })?;
        if notice.notified_on > month.last_of_month() {
            nominal = crate::calendar::add_days(notice.notified_on, 21)
                .ok_or("PAYG instalment due date is outside the calendar")?;
            due_date = next_business_day(nominal)?;
        }
        notice.amount
    };
    magnitude(amount, "PAYG instalment")?;
    Ok((
        nominal,
        PaygInstalment {
            quarter: quarter_label(month),
            due_date,
            amount,
        },
    ))
}

fn validate_input(input: &Input, default_deferred: Option<bool>) -> Result<Cycle, String> {
    if input.rate.is_some() == input.notified_amounts.is_some() {
        return Err("give either rate or notified_amounts".into());
    }
    let deferred = input
        .deferred_bas_payer
        .or(default_deferred)
        .ok_or("missing field `deferred_bas_payer`")?;
    let cycle = instalment_cycle(deferred, input.channel, input.december_agent_date)?;
    if let Some(rate) = input.rate {
        fraction(rate, "instalment rate")?;
    }
    let first = input
        .instalment_income
        .keys()
        .next()
        .ok_or("instalment_income needs at least one month")?;
    if !((month_start(first)?.month() - 1) as u32).is_multiple_of(3) {
        return Err("instalment_income must start at the beginning of a quarter".into());
    }
    months(&input.instalment_income, true)?;
    Ok(cycle)
}

pub(crate) fn schedule(
    mut input: Input,
    default_deferred: Option<bool>,
) -> Result<Vec<(Date, PaygInstalment)>, String> {
    let cycle = validate_input(&input, default_deferred)?;
    let mut income = [0.0; 3];
    let mut notices = input.notified_amounts.take().unwrap_or_default();
    let mut result = Vec::new();
    for (key, &value) in &input.instalment_income {
        magnitude(value, "instalment income")?;
        let month = month_start(key)?;
        let index = (((month.month() - 1) as u32) % 3) as usize;
        income[index] = value;
        if index != 2 {
            continue;
        }
        result.push(quarter_instalment(
            key,
            month,
            income,
            cycle,
            &input,
            &mut notices,
        )?);
    }
    if !notices.is_empty() {
        return Err(format!(
            "notified_amounts names quarters that instalment_income does not finish: {}",
            notices.into_keys().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(result)
}
