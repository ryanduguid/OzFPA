//! Board briefings from monthly forecasts and optional weekly cash summaries.

use std::fmt::Write;

use yaml_serde::{Number, Value};

use crate::{Cash13Runway, MonthlyTable, Summary, actuals::Amount, score::amount_sum};

/// Weekly details for [to_briefing_md]. An absent list omits the line for older reports.
/// An empty list records that there were no weeks below zero.
#[derive(Debug)]
pub struct BriefingRunway<'a> {
    pub min_cash: Number,
    pub min_week: usize,
    pub first_negative_week: Option<usize>,
    pub negative_weeks: Option<&'a [usize]>,
}

impl<'a> From<&'a Summary> for BriefingRunway<'a> {
    fn from(s: &'a Summary) -> Self {
        Self {
            min_cash: s.min_cash.into(),
            min_week: s.min_week,
            first_negative_week: s.first_negative_week,
            negative_weeks: Some(&s.negative_weeks),
        }
    }
}

impl<'a> From<&'a Cash13Runway> for BriefingRunway<'a> {
    fn from(s: &'a Cash13Runway) -> Self {
        Self {
            min_cash: s.min_cash.into(),
            min_week: s.min_week,
            first_negative_week: s.first_negative_week,
            negative_weeks: Some(&s.negative_weeks),
        }
    }
}

const COLUMNS: [&str; 4] = ["revenue", "ebitda", "net_income", "ending_cash"];
const FINITE: &str = "financial reporting values must be finite numbers";

fn amount(value: Option<&Value>) -> Result<Amount, String> {
    let amount = match value {
        Some(Value::Number(n)) => Amount::from(n.clone()),
        Some(Value::Bool(b)) => Amount::Integer(i128::from(*b)),
        _ => return Err(FINITE.into()),
    };
    if !amount.value().is_finite() {
        return Err(FINITE.into());
    }
    Ok(amount)
}

pub(crate) fn grouped_digits(text: &mut String, integer: &str) {
    for (index, digit) in integer.chars().enumerate() {
        if index != 0 && (integer.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
}

/// Format a signed cash amount with grouped digits and 2 decimal places.
/// This is a display value. Keep the original amount for calculations.
pub fn format_cash(amount: f64) -> String {
    let fixed = format!("{:.2}", amount.abs());
    let Some((integer, fraction)) = fixed.split_once('.') else {
        return amount.to_string();
    };
    let mut result = String::with_capacity(fixed.len() + integer.len() / 3 + 1);
    if amount.is_sign_negative() {
        result.push('-');
    }
    grouped_digits(&mut result, integer);
    result.push('.');
    result.push_str(fraction);
    result
}

fn money(text: &mut String, value: Amount) -> Result<(), String> {
    let digits = match value {
        Amount::Integer(n) => n.unsigned_abs().to_string(),
        Amount::Float(x) if x.is_finite() => format!("{:.0}", x.abs()),
        _ => return Err(FINITE.into()),
    };
    text.push_str(if value.value() < 0.0 { "-$" } else { "$" });
    grouped_digits(text, &digits);
    Ok(())
}

fn weeks_text(text: &mut String, weeks: &[usize]) {
    match weeks {
        [] => text.push_str("none"),
        [week] => write!(text, "1 (week {week})").unwrap(),
        [first, middle @ .., last] => {
            write!(text, "{} (weeks {first}", weeks.len()).unwrap();
            for week in middle {
                write!(text, ", {week}").unwrap();
            }
            write!(text, " and {last})").unwrap();
        }
    }
}

fn runway_text(text: &mut String, runway: BriefingRunway<'_>) -> Result<(), String> {
    text.push_str("\n## 13-Week Cash Runway\n\n- **Trough:** ");
    money(text, runway.min_cash.into())?;
    writeln!(text, " (week {})", runway.min_week).unwrap();
    text.push_str("- **First negative week:** ");
    match runway.first_negative_week {
        Some(week) => writeln!(text, "week {week}").unwrap(),
        None => text.push_str("none\n"),
    }
    if let Some(weeks) = runway.negative_weeks {
        text.push_str("- **Weeks below zero:** ");
        weeks_text(text, weeks);
        text.push('\n');
    }
    Ok(())
}

fn briefing_rows(forecast: &MonthlyTable) -> Result<Vec<[Amount; 4]>, String> {
    if forecast.is_empty() {
        return Err("forecast_df has no rows to brief".into());
    }
    let mut missing = COLUMNS
        .iter()
        .filter(|&&name| !forecast.values().any(|row| row.contains_key(name)))
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        missing.sort_unstable();
        return Err(format!(
            "forecast_df missing required columns: [{}]",
            missing.join(", ")
        ));
    }
    forecast
        .values()
        .map(|row| {
            let [revenue, ebitda, income, cash] = COLUMNS.map(|key| amount(row.get(key)));
            Ok([revenue?, ebitda?, income?, cash?])
        })
        .collect()
}

/// Render a Markdown briefing in [MonthlyTable] key order. Revenue, EBITDA and
/// net income are totals. Ending cash is the final balance. No file is written.
///
/// ```
/// let monthly = yaml_serde::from_str(
///     "2026-07: {revenue: 500, ebitda: 80, net_income: 60, ending_cash: 200}"
/// ).unwrap();
/// let weekly = au_fpa_pack::cash13("opening_cash: 200", None)?;
/// let report = au_fpa_pack::to_briefing_md(&monthly, None, Some((&weekly.scenarios[0]).into()))?;
/// assert!(report.contains("**Trough:** $200 (week 1)"));
/// # Ok::<(), String>(())
/// ```
pub fn to_briefing_md(
    forecast: &MonthlyTable,
    title: Option<&str>,
    runway: Option<BriefingRunway<'_>>,
) -> Result<String, String> {
    let rows = briefing_rows(forecast)?;
    let mut text = format!(
        "# {}\n\n## Headline\n\n",
        title.unwrap_or("Cash Flow Briefing")
    );
    for (index, label) in ["Revenue", "EBITDA", "Net income"].iter().enumerate() {
        write!(text, "- **{label}:** ").unwrap();
        money(&mut text, amount_sum(rows.iter().map(|row| row[index])))?;
        text.push('\n');
    }
    text.push_str("- **Ending cash:** ");
    money(&mut text, rows.last().unwrap()[3])?;
    text.push('\n');
    if let Some(runway) = runway {
        runway_text(&mut text, runway)?;
    }
    text.push_str("\n## Monthly\n\n| Month | Revenue | EBITDA | Net Income | Ending Cash |\n|---|---|---|---|---|\n");
    for (period, row) in forecast.keys().zip(rows) {
        write!(text, "| {period}").unwrap();
        for value in row {
            text.push_str(" | ");
            money(&mut text, value)?;
        }
        text.push_str(" |\n");
    }
    Ok(text)
}

#[cfg(test)]
#[path = "briefing_tests.rs"]
mod tests;
