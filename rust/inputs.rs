use std::{collections::BTreeMap, fmt, ops::RangeInclusive};

use jiff::civil::Date;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{DeserializeOwned, Error, Visitor},
};
use yaml_serde::Value;

use crate::python_text::{DateFields, date_fields, date_text, to_date};

// Deserialising a tagged week key can erase the tag and overwrite a payment.
fn tagged(value: &Value) -> bool {
    match value {
        Value::Tagged(_) => true,
        Value::Sequence(items) => items.iter().any(tagged),
        Value::Mapping(entries) => entries
            .iter()
            .any(|(key, value)| tagged(key) || tagged(value)),
        _ => false,
    }
}

pub fn parse<T: DeserializeOwned>(text: &str) -> Result<T, String> {
    // Resolve scalar types and reject duplicate mapping keys before deserialising.
    let value: Value = yaml_serde::from_str(text).map_err(|e| e.to_string())?;
    parse_mapping(value)
}

pub(crate) fn parse_mapping<T: DeserializeOwned>(value: Value) -> Result<T, String> {
    if !value.is_mapping() {
        return Err("expected a YAML mapping".into());
    }
    untagged(value)
}

pub(crate) fn untagged<T: DeserializeOwned>(value: Value) -> Result<T, String> {
    if tagged(&value) {
        return Err("unsupported YAML tag".into());
    }
    yaml_serde::from_value(value).map_err(|e| e.to_string())
}

// YAML treats null as an empty collection. Only an omitted field may default.
pub fn non_null<'de, T: Deserialize<'de>, D: Deserializer<'de>>(input: D) -> Result<T, D::Error> {
    Option::deserialize(input)?.ok_or_else(|| D::Error::custom("expected a collection, found null"))
}

pub fn date<'de, D: Deserializer<'de>>(input: D) -> Result<Date, D::Error> {
    let text = String::deserialize(input)?;
    parse_date(&text).map_err(D::Error::custom)
}

pub fn iso_date<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Date>, D::Error> {
    Option::<String>::deserialize(input)?
        .as_deref()
        .map(parse_date)
        .transpose()
        .map_err(D::Error::custom)
}

pub fn parse_date(text: &str) -> Result<Date, &'static str> {
    let invalid = "expected YYYY-MM-DD in years 1 to 9999";
    let day: Date = text.parse().map_err(|_| invalid)?;
    if day.year() < 1 || day.year() > 9999 || day.to_string() != text {
        return Err(invalid);
    }
    Ok(day)
}

struct SpacedDate(DateFields);

impl<'de> Deserialize<'de> for SpacedDate {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Text;

        impl Visitor<'_> for Text {
            type Value = SpacedDate;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a formatted date string")
            }

            fn visit_str<E: Error>(self, text: &str) -> Result<SpacedDate, E> {
                date_fields(text).map(SpacedDate).map_err(E::custom)
            }
        }

        input.deserialize_str(Text)
    }
}

impl SpacedDate {
    fn held(self) -> Result<Date, String> {
        to_date(self.0)
            .ok_or_else(|| format!("{} is outside years -9999 to 9999", date_text(self.0)))
    }
}

/// Read a date in the spellings `date_fields` accepts, such as `2027-6-30`.
pub(crate) fn spaced_date<'de, D: Deserializer<'de>>(input: D) -> Result<Date, D::Error> {
    SpacedDate::deserialize(input)?
        .held()
        .map_err(D::Error::custom)
}

/// Read an optional last reviewed date as `spaced_date` does. One after 9999
/// covers every month that a forecast can name, as the last day of 9999 does.
pub(crate) fn reviewed_until<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<Option<Date>, D::Error> {
    Option::<SpacedDate>::deserialize(input)?
        .map(|day| {
            if day.0.0 > 9999 {
                Ok(Date::MAX)
            } else {
                day.held()
            }
        })
        .transpose()
        .map_err(D::Error::custom)
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub opening_cash: f64,
    #[serde(default = "horizon")]
    pub weeks: usize,
    #[serde(default, deserialize_with = "non_null")]
    pub receipts: Vec<Flow>,
    #[serde(default, deserialize_with = "non_null")]
    pub disbursements: Vec<Flow>,
    pub facility_limit: Option<f64>,
    #[serde(default)]
    pub opening_drawn: f64,
    #[serde(default)]
    pub facility_rate: Option<f64>,
    #[serde(default)]
    pub headroom_buffer: f64,
    #[serde(default, deserialize_with = "non_null")]
    pub facility_draws: Vec<Flow>,
    #[serde(default, deserialize_with = "non_null")]
    pub facility_repayments: Vec<Flow>,
    #[serde(default)]
    pub min_cash: Option<f64>,
    #[serde(default)]
    pub auto_draw: bool,
    #[serde(default)]
    pub sweep_surplus: bool,
    #[serde(default)]
    pub min_liquidity: Option<f64>,
    #[serde(default, deserialize_with = "iso_date")]
    pub window_start: Option<Date>,
    /// What the reader must check, such as a payment left out. The workbook
    /// and command output repeat these.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub notes: Vec<String>,
}

pub fn horizon() -> usize {
    13
}

pub(crate) fn window_week(day: Date, start: Date, weeks: usize) -> Option<u64> {
    let week = u64::try_from((day - start).get_days()).ok()? / 7 + 1;
    (week <= weeks as u64).then_some(week)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Alternatives {
    #[serde(deserialize_with = "non_null")]
    pub scenarios: Vec<Scenario>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub name: String,
    pub opening_cash: Option<f64>,
    #[serde(default, deserialize_with = "non_null")]
    pub receipts: Vec<Change>,
    #[serde(default, deserialize_with = "non_null")]
    pub disbursements: Vec<Change>,
    #[serde(default, deserialize_with = "non_null")]
    pub add_receipts: Vec<Flow>,
    #[serde(default, deserialize_with = "non_null")]
    pub add_disbursements: Vec<Flow>,
    #[serde(default, deserialize_with = "non_null")]
    pub extra_receipts: BTreeMap<usize, f64>,
    #[serde(default, deserialize_with = "non_null")]
    pub extra_payments: BTreeMap<usize, f64>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    name: String,
    #[serde(default = "one")]
    amount_factor: f64,
    #[serde(default)]
    delay_weeks: u64,
}

fn one() -> f64 {
    1.0
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Flow {
    pub name: String,
    pub amount: f64,
    pub start_week: u64,
    pub end_week: Option<u64>,
    #[serde(default)]
    pub recurrence: Recurrence,
    #[serde(default, deserialize_with = "iso_date")]
    pub anchor_date: Option<Date>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Recurrence {
    #[default]
    Once,
    Weekly,
    Biweekly,
    Monthly,
    Quarterly,
}

pub fn magnitude(value: f64, label: &str) -> Result<(), String> {
    if value.is_finite() && value >= 0.0 {
        Ok(())
    } else {
        Err(format!("{label} must be finite and non-negative"))
    }
}

// Python str.strip also treats the four ASCII separators as whitespace.
pub fn space(ch: char) -> bool {
    ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)
}

fn trim_name(raw: &str) -> &str {
    raw.trim_matches(space)
}

pub fn name(raw: &str) -> Result<&str, String> {
    let clean = trim_name(raw);
    if clean.is_empty() {
        return Err("a name cannot be blank".into());
    }
    Ok(clean)
}

impl Flow {
    pub(crate) fn once(label: String, amount: f64, start_week: u64) -> Self {
        let clean = trim_name(&label);
        Self {
            name: if clean.len() == label.len() {
                label
            } else {
                clean.into()
            },
            amount,
            start_week,
            end_week: None,
            recurrence: Recurrence::Once,
            anchor_date: None,
        }
    }

    fn shifted_anchor(&self, delay: u64) -> Result<Date, String> {
        let anchor = self.anchor_date.ok_or("missing anchor_date")?;
        if !(1..=9999).contains(&anchor.year()) {
            return Err("anchor_date outside calendar".into());
        }
        let days = delay.checked_mul(7).ok_or("delay too large")?;
        crate::calendar::add_days(anchor, i64::try_from(days).map_err(|_| "delay too large")?)
            .filter(|day| day.year() <= 9999)
            .ok_or_else(|| "delay outside calendar".into())
    }

    fn adjusted(
        &self,
        window: Option<Date>,
        change: Option<&Change>,
    ) -> Result<Adjustment, String> {
        name(&self.name)?;
        magnitude(self.amount, "amount")?;
        let delay = change.map_or(0, |c| c.delay_weeks);
        let amount = self.amount * change.map_or(1.0, |c| c.amount_factor);
        magnitude(amount, "scaled amount")?;
        if self.start_week == 0 || self.end_week.is_some_and(|end| end < self.start_week) {
            return Err("require 1 <= start_week <= end_week".into());
        }
        let dates = match self.recurrence {
            Recurrence::Monthly | Recurrence::Quarterly => {
                let first = window.ok_or("monthly and quarterly flows need window_start")?;
                validate_date(first)?;
                Some((first, self.shifted_anchor(delay)?))
            }
            _ if self.anchor_date.is_some() => {
                return Err("only monthly and quarterly flows take anchor_date".into());
            }
            _ => None,
        };
        Ok(Adjustment {
            amount,
            delay,
            dates,
        })
    }

    pub(crate) fn normalise(&mut self, window: Option<Date>) -> Result<(), String> {
        self.adjusted(window, None)?;
        let clean = trim_name(&self.name);
        if clean.len() != self.name.len() {
            self.name = clean.into();
        }
        Ok(())
    }

    pub fn post(
        &self,
        window: Option<Date>,
        change: Option<&Change>,
        weeks: usize,
        mut post: impl FnMut(usize, f64),
    ) -> Result<(), String> {
        let Adjustment {
            amount,
            delay,
            dates,
        } = self.adjusted(window, change)?;
        let start = self.start_week.saturating_add(delay);
        let end = self
            .end_week
            .unwrap_or(u64::MAX)
            .saturating_add(delay)
            .min(weeks as u64);
        let mut add = |week: u64| post(week as usize - 1, amount);
        if let Some((first, shifted)) = dates {
            let step = if self.recurrence == Recurrence::Monthly {
                1
            } else {
                3
            };
            calendar_weeks(first, shifted, step, start..=end, add);
        } else if self.recurrence == Recurrence::Once {
            if start <= end {
                add(start);
            }
        } else {
            let step = if self.recurrence == Recurrence::Weekly {
                1
            } else {
                2
            };
            (start..=end).step_by(step).for_each(add);
        }
        Ok(())
    }

    pub(crate) fn changed(
        &self,
        window: Option<Date>,
        change: Option<&Change>,
    ) -> Result<Self, String> {
        let Adjustment {
            amount,
            delay,
            dates,
        } = self.adjusted(window, change)?;
        // Projection can ignore weeks beyond the horizon. A reusable schedule must
        // preserve those week numbers exactly or fail before returning any rows.
        let shifted = |week: u64| week.checked_add(delay).ok_or("delay outside week range");
        Ok(Self {
            name: trim_name(&self.name).into(),
            amount,
            start_week: shifted(self.start_week)?,
            end_week: self.end_week.map(shifted).transpose()?,
            anchor_date: dates.map(|(_, anchor)| anchor),
            recurrence: self.recurrence,
        })
    }
}

struct Adjustment {
    amount: f64,
    delay: u64,
    dates: Option<(Date, Date)>,
}

pub(crate) fn validate_date(day: Date) -> Result<(), String> {
    if !(1..=9999).contains(&day.year()) {
        return Err("window_start outside calendar".into());
    }
    Ok(())
}

fn calendar_weeks(
    window: Date,
    anchor: Date,
    step: u32,
    weeks: RangeInclusive<u64>,
    mut add: impl FnMut(u64),
) {
    for day in calendar_dates(anchor, window, step) {
        let week = i64::from((day - window).get_days()).div_euclid(7) + 1;
        if week > *weeks.end() as i64 {
            break;
        }
        if let Ok(week) = u64::try_from(week)
            && weeks.contains(&week)
        {
            add(week);
        }
    }
}

// Offset the original date each time. February must not reset a 31st anchor.
pub(crate) fn calendar_dates(anchor: Date, start: Date, step: u32) -> impl Iterator<Item = Date> {
    let month = |day: Date| day.year() as u32 * 12 + ((day.month() - 1) as u32);
    let elapsed = month(start).saturating_sub(month(anchor));
    (elapsed / step..)
        .map_while(move |n| {
            i64::from(n)
                .checked_mul(i64::from(step))
                .and_then(|m| crate::calendar::add_months(anchor, m))
        })
        .take_while(|day| day.year() <= 9999)
        .skip_while(move |day| *day < start)
}

pub(crate) fn visit_flows(
    base: &[Flow],
    changes: &[Change],
    additions: &[Flow],
    mut visit: impl FnMut(&Flow, Option<&Change>) -> Result<(), String>,
) -> Result<(), String> {
    let mut by_name = BTreeMap::new();
    for change in changes {
        magnitude(change.amount_factor, "amount_factor")?;
        let key = name(&change.name)?;
        if by_name.insert(key, (change, false)).is_some() {
            return Err(format!("duplicate change for {key}"));
        }
    }
    for flow in base {
        let change = by_name
            .get_mut(trim_name(&flow.name))
            .map(|(change, seen)| {
                *seen = true;
                *change
            });
        visit(flow, change)?;
    }
    if let Some((key, _)) = by_name.iter().find(|(_, (_, seen))| !seen) {
        return Err(format!("no matching base flow named {key}"));
    }
    for flow in additions {
        visit(flow, None)?;
    }
    Ok(())
}

// Match the compensated additions that pandas uses within each group.
#[derive(Clone, Default)]
pub(crate) struct Sum {
    pub total: f64,
    correction: f64,
}

impl Sum {
    pub fn add(&mut self, amount: f64) {
        let next = amount - self.correction;
        let total = self.total + next;
        self.correction = (total - self.total) - next;
        self.total = total;
    }
}
