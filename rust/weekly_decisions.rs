//! Retain named scenario changes and deferred receipts with a weekly forecast.
use serde_json::{Value, json};

use crate::{
    Config, Recurrence, entity::finite, forecast_cases, inputs::Scenario, weekly::adjusted,
};

fn deferred(config: &Config) -> Vec<Value> {
    config
        .receipts
        .iter()
        .filter(|flow| flow.recurrence == Recurrence::Once && flow.start_week > config.weeks as u64)
        .map(|flow| json!({"name":flow.name,"amount":flow.amount,"week":flow.start_week}))
        .collect()
}

/// Show the effect of each named scenario against the base, including one-off
/// collections deferred beyond the horizon. Each path is projected once.
///
/// # Errors
/// Returns an error for invalid or duplicate scenarios or a non-finite change.
pub fn cash13_decisions(config: &Config, scenarios: &str) -> Result<Vec<Value>, String> {
    let (report, cases) = forecast_cases(config, Some(scenarios))?;
    let baseline = report.scenarios[0].ending_cash;
    let mut decisions = Vec::new();
    for (summary, case) in report
        .scenarios
        .iter()
        .zip(std::iter::once(None).chain(cases.iter().map(Some)))
    {
        let change = summary.ending_cash - baseline;
        finite(change, "ending_cash_change")?;
        let (assumptions, outside) = if let Some(case) = case {
            let mut changes = json!(case);
            changes
                .as_object_mut()
                .expect("scenario is a mapping")
                .remove("name");
            (changes, deferred(&adjusted(config, case)?))
        } else {
            (json!({}), deferred(config))
        };
        let mut row = json!(summary);
        row["ending_cash_change"] = json!(change);
        row["changed_assumptions"] = assumptions;
        row["one_off_receipts_beyond_horizon"] = json!(outside);
        decisions.push(row);
    }
    Ok(decisions)
}

/// Rerun a weekly path with just enough extra opening cash to cover a floor.
/// Opening cash and intraday movements do not enter the weekly minimum.
///
/// # Errors
/// Returns an error if the configuration, floor or either forecast is invalid.
pub fn opening_buffer(config: &Config, floor: f64) -> Result<Value, String> {
    config.validate()?;
    finite(floor, "floor")?;
    let metrics = |opening_cash| {
        let path = config.project(&Scenario {
            opening_cash: Some(opening_cash),
            ..Scenario::default()
        })?;
        let summary = config.summary("base", &path);
        let mut values = json!(summary);
        values
            .as_object_mut()
            .expect("summary is a mapping")
            .remove("scenario");
        Ok::<_, String>((summary.min_cash, values))
    };
    let (minimum, before) = metrics(config.opening_cash)?;
    let buffer = (floor - minimum).max(0.0);
    let opening = config.opening_cash + buffer;
    finite(opening, "buffered_opening_cash")?;
    let (_, after) = metrics(opening)?;
    Ok(json!({
        "unbuffered":before,"meets_floor_without_buffer":minimum>=floor,
        "additional_opening_buffer":buffer,"buffered_opening_cash":opening,
        "buffered":after,"one_off_receipts_beyond_horizon":deferred(config)
    }))
}
