//! Australian financial years end on 30 June. The label uses the ending year.

use std::collections::BTreeMap;

use indexmap::IndexMap;
use jiff::{Span, civil::Date};
use yaml_serde::Value;

use crate::{
    MonthlyTable, capital::PreciseSum, entity::periods, inputs::parse_mapping, monthly::month_start,
};

pub(crate) fn add_days(day: Date, days: i64) -> Option<Date> {
    Span::new()
        .try_days(days)
        .ok()
        .and_then(|span| day.checked_add(span).ok())
}

pub(crate) fn sub_days(day: Date, days: i64) -> Option<Date> {
    Span::new()
        .try_days(days)
        .ok()
        .and_then(|span| day.checked_sub(span).ok())
}

pub(crate) fn add_months(day: Date, months: i64) -> Option<Date> {
    Span::new()
        .try_months(months)
        .ok()
        .and_then(|span| day.checked_add(span).ok())
}

pub fn fy_year(day: Date) -> i32 {
    i32::from(day.year()) + i32::from(day.month() > 6)
}

pub(crate) fn financial_quarter(day: Date) -> (i32, u32) {
    (fy_year(day), ((day.month() + 5) % 12 / 3 + 1) as u32)
}

pub fn fy_label(day: Date) -> String {
    format!("FY{}", fy_year(day))
}

pub fn fy_quarter_label(day: Date) -> String {
    let (year, quarter) = financial_quarter(day);
    format!("Q{quarter} FY{year}")
}

pub fn fy_half_label(day: Date) -> String {
    let half = if day.month() > 6 { 1 } else { 2 };
    format!("{half}H {}", fy_label(day))
}

/// Return the July to June month keys for a complete financial year.
pub fn fy_month_range(year: i32) -> Result<Vec<String>, String> {
    if !(2..=9999).contains(&year) {
        return Err("financial year must end in years 2 to 9999".into());
    }
    periods(&format!("{:04}-07", year - 1), 12).map(|(_, months)| months)
}

pub fn format_au_date(day: Date) -> String {
    format!("{:02}/{:02}/{:04}", day.day(), day.month(), day.year())
}

/// Group labels in calendar order, with a total for each supplied line.
pub type FiscalSummary = IndexMap<String, BTreeMap<String, Value>>;

/// Sum monthly flow lines by `fy`, `half` or `quarter`. Missing months are allowed.
/// Each row must supply the same numeric lines. Explicit nulls contribute zero.
/// Select flows before calling. Closing balances and ratios need different treatment.
pub fn fy_summary(frame: &MonthlyTable, by: &str) -> Result<FiscalSummary, String> {
    let label = match by {
        "fy" => fy_label,
        "half" => fy_half_label,
        "quarter" => fy_quarter_label,
        _ => return Err("by must be 'fy', 'quarter' or 'half'".into()),
    };
    let Some((_, first)) = frame.first_key_value() else {
        return Ok(IndexMap::new());
    };
    // pandas selects one type per column across all periods. Keep all-integer
    // columns exact and use compensated sums for floats in calendar order.
    let mut empty = vec![Total::Integer(0); first.len()];
    for (month, row) in frame {
        if row.keys().ne(first.keys()) {
            return Err(format!(
                "{month} must have the same lines as the first month"
            ));
        }
        for (kind, value) in empty.iter_mut().zip(row.values()) {
            if matches!(kind, Total::Integer(_)) && integer(value).is_none() {
                *kind = Total::Float(PreciseSum::default());
            }
        }
    }

    let mut groups = IndexMap::new();
    for (month, row) in frame {
        let totals = groups
            .entry(label(month_start(month)?))
            .or_insert_with(|| empty.clone());
        for (total, (name, value)) in totals.iter_mut().zip(row) {
            total
                .add(value)
                .map_err(|reason| format!("{month} {name}: {reason}"))?;
        }
    }
    let mut result = FiscalSummary::new();
    for (period, totals) in groups {
        let mut row = BTreeMap::new();
        for (name, total) in first.keys().zip(totals) {
            row.insert(
                name.clone(),
                total
                    .value()
                    .map_err(|reason| format!("{period} {name}: {reason}"))?,
            );
        }
        result.insert(period, row);
    }
    Ok(result)
}

#[derive(Clone)]
enum Total {
    Integer(i128),
    Float(PreciseSum),
}

fn integer(value: &Value) -> Option<i128> {
    value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from))
}

impl Total {
    fn add(&mut self, value: &Value) -> Result<(), String> {
        match self {
            Self::Integer(total) => *total += integer(value).ok_or("expected an integer")?,
            Self::Float(_) if value.is_null() => return Ok(()),
            Self::Float(sum) => {
                let n = value.as_f64().ok_or("expected a number or null")?;
                if integer(value).is_some_and(|whole| whole != n as i128) {
                    return Err("would lose integer precision".into());
                }
                sum.add(n, "amount")?;
            }
        }
        Ok(())
    }

    fn value(self) -> Result<Value, &'static str> {
        match self {
            Self::Integer(n) => i64::try_from(n)
                .map(Value::from)
                .or_else(|_| u64::try_from(n).map(Value::from))
                .map_err(|_| "integer total out of range"),
            Self::Float(sum) => Ok(Value::from(sum.total())),
        }
    }
}

/// Read a month-keyed YAML or JSON table. Refuse null rows before YAML can
/// silently turn them into empty mappings.
pub fn fy_summary_from_config(config: &str, by: &str) -> Result<FiscalSummary, String> {
    fy_summary(&read_months(config)?, by)
}

/// Require an unbroken series of complete financial years, halves or quarters.
/// As in `fy_summary`, an explicit null is a supplied amount of zero.
pub fn complete_fy_summary_from_config(config: &str, by: &str) -> Result<FiscalSummary, String> {
    let frame = read_months(config)?;
    crate::monthly::months(&frame, true)?;
    let summary = fy_summary(&frame, by)?;
    let width = match by {
        "quarter" => 3,
        "half" => 6,
        _ => 12,
    };
    if frame.is_empty() || frame.len() != width * summary.len() {
        return Err(format!("expected complete {by} periods of {width} months"));
    }
    Ok(summary)
}

fn read_months(config: &str) -> Result<MonthlyTable, String> {
    let value: Value = yaml_serde::from_str(config).map_err(|e| e.to_string())?;
    if let Some(rows) = value.as_mapping()
        && rows.values().any(|row| !row.is_mapping())
    {
        return Err("each month needs a mapping of line names to amounts".into());
    }
    parse_mapping(value)
}
