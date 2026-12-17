//! The cash planning examples exchange decimal strings and dated JSON records.
use bigdecimal::BigDecimal;
use chrono::NaiveDate;
use yaml_serde::Value;

use crate::inputs::parse_date;

pub(super) type Check<T> = Result<T, &'static str>;

pub(super) fn document(input: &str) -> Check<Value> {
    // The JSON decoder checks syntax and Mapping rejects duplicate keys, including
    // ones below a document or a payment plan.
    serde_json::from_str(input).map_err(|_| "Expected JSON with unique keys")
}

pub(super) fn fields(row: &Value, names: &[&str]) -> Check<()> {
    if row.as_mapping().is_some_and(|m| m.len() == names.len())
        && names.iter().all(|key| row.get(*key).is_some())
    {
        Ok(())
    } else {
        Err("Unexpected fields in the cash record")
    }
}

pub(super) fn text<'a>(row: &'a Value, field: &str) -> Check<&'a str> {
    row[field]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("Expected non-blank text")
}

pub(super) fn day(row: &Value, field: &str) -> Check<NaiveDate> {
    parse_date(text(row, field)?)
}

pub(super) fn rows<'a>(row: &'a Value, field: &str) -> Check<&'a [Value]> {
    row[field]
        .as_sequence()
        .map(Vec::as_slice)
        .ok_or("Expected a list of cash records")
}

pub(super) fn money(row: &Value, field: &str) -> Check<BigDecimal> {
    bounded(text(row, field)?, 15)
}

pub(super) fn bounded(value: &str, digits: usize) -> Check<BigDecimal> {
    let raw = value.strip_prefix('-').unwrap_or(value);
    let (whole, places) = raw.split_once('.').unwrap_or((raw, "0"));
    if !(1..=digits).contains(&whole.len())
        || !(1..=2).contains(&places.len())
        || !whole
            .bytes()
            .chain(places.bytes())
            .all(|c| c.is_ascii_digit())
    {
        return Err("Use bounded decimal strings with at most 2 places");
    }
    Ok(value.parse().expect("validated bounded decimal"))
}
