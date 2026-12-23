//! Forecast payroll deadlines from the same reviewed rule tables as Python.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use jiff::{
    ToSpan,
    civil::{Date, Weekday},
};
use serde::{Deserialize, Deserializer, de};

use crate::gst::{Channel, Cycle, activity_statement_nominal};
use crate::inputs::{date, parse};
use crate::tax_dates::{Due, next_business_day, reviewed_holiday};

/// Determines the business days and coverage for super guarantee deadlines.
pub trait PayrollBusinessCalendar {
    /// Count business days after the given day.
    fn add_business_days(&self, day: Date, count: u32) -> Result<Date, String>;

    /// Refuse dates outside the calendar's reviewed coverage.
    fn check_horizon(&self, day: Date) -> Result<(), String>;
}

/// Caller-supplied super calendar with whole-of-state or territory holidays.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PayrollHolidayCalendar {
    #[serde(deserialize_with = "date")]
    pub reviewed_from: Date,
    #[serde(deserialize_with = "date")]
    pub reviewed_until: Date,
    #[serde(deserialize_with = "holiday_dates")]
    pub holidays: BTreeSet<Date>,
}

fn holiday_dates<'de, D: serde::Deserializer<'de>>(input: D) -> Result<BTreeSet<Date>, D::Error> {
    let days: Vec<String> = crate::inputs::non_null(input)?;
    days.into_iter()
        .map(|text| crate::inputs::parse_date(&text).map_err(serde::de::Error::custom))
        .collect()
}

impl PayrollHolidayCalendar {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.reviewed_from > self.reviewed_until {
            return Err("super calendar reviewed_from must not follow reviewed_until".into());
        }
        Ok(())
    }

    pub(crate) fn is_business_day(&self, day: Date) -> Result<bool, String> {
        self.check_horizon(day)?;
        Ok(day.weekday().to_monday_one_offset() <= 5 && !self.holidays.contains(&day))
    }
}

impl PayrollBusinessCalendar for PayrollHolidayCalendar {
    fn add_business_days(&self, mut day: Date, mut count: u32) -> Result<Date, String> {
        while count > 0 {
            day = day
                .tomorrow()
                .ok()
                .ok_or("super due date is outside the calendar")?;
            if self.is_business_day(day)? {
                count -= 1;
            }
        }
        Ok(day)
    }

    fn check_horizon(&self, day: Date) -> Result<(), String> {
        if !(self.reviewed_from..=self.reviewed_until).contains(&day) {
            return Err(format!("{day} falls outside the reviewed super calendar"));
        }
        Ok(())
    }
}

fn month_start(day: Date) -> Date {
    day.first_of_month()
}

fn quarter_end(month: Date) -> Date {
    let end = (month.month() as u8).div_ceil(3) * 3;
    Date::new(month.year(), end as i8, 1).expect("first day of the last month of a quarter")
}

#[derive(Deserialize)]
struct SuperRules {
    reviewed_until: Date,
    payday_super_from: Date,
    usual_period_business_days: u32,
    quarterly_due: BTreeMap<String, Due>,
    unresolved_business_days: BTreeMap<Date, String>,
}

static SUPER: LazyLock<SuperRules> = LazyLock::new(|| {
    parse(include_str!("../pyfpa/au/data/super_guarantee.yaml"))
        .expect("bundled super guarantee dates")
});

/// Weekdays the law does not settle as business days, for super only.
pub(crate) fn unresolved_business_days() -> &'static BTreeMap<Date, String> {
    &SUPER.unresolved_business_days
}

pub(crate) fn payday_terms(initial: bool) -> (Date, u32) {
    (
        SUPER.payday_super_from,
        if initial {
            20
        } else {
            SUPER.usual_period_business_days
        },
    )
}

/// Find the standard super guarantee receipt deadline for the given payday.
/// The caller supplies business days and the calendar's reviewed span.
pub fn super_guarantee_due_date(
    payday: Date,
    calendar: &dyn PayrollBusinessCalendar,
) -> Result<Date, String> {
    Ok(super_dates(payday, calendar, false)?.0)
}

pub(crate) fn super_dates(
    payday: Date,
    calendar: &dyn PayrollBusinessCalendar,
    initial: bool,
) -> Result<(Date, u32, Date), String> {
    if payday > SUPER.reviewed_until {
        return Err(format!("{payday} exceeds reviewed super guarantee dates"));
    }
    let (transition, days) = payday_terms(initial);
    let (due, days) = if payday >= transition {
        (calendar.add_business_days(payday, days)?, days)
    } else {
        if initial {
            return Err("initial_contribution requires the Payday Super regime".into());
        }
        let period = quarter_end(month_start(payday));
        let nominal = SUPER.quarterly_due[&format!("{:02}", period.month())].after(period);
        let prior = nominal
            .yesterday()
            .ok()
            .ok_or("super due date is outside the calendar")?;
        (calendar.add_business_days(prior, 1)?, 0)
    };
    calendar.check_horizon(due)?;
    Ok((due, days, SUPER.reviewed_until))
}

#[derive(Deserialize)]
struct PayrollTaxRules {
    reviewed_until: Date,
    due_dates: BTreeMap<String, PayrollTaxDates>,
}

#[derive(Deserialize)]
struct PayrollTaxDates {
    source_url: String,
    monthly_day: i8,
    december_day: Option<i8>,
    june_day: Option<i8>,
    #[serde(deserialize_with = "weekend_days")]
    weekend_days_moved: Vec<Weekday>,
    #[serde(default, deserialize_with = "optional_weekend_days")]
    june_weekend_days_moved: Option<Vec<Weekday>>,
    #[serde(default)]
    dated: BTreeMap<String, Date>,
}

fn parse_weekday(name: &str) -> Result<Weekday, String> {
    match name {
        "Monday" => Ok(Weekday::Monday),
        "Tuesday" => Ok(Weekday::Tuesday),
        "Wednesday" => Ok(Weekday::Wednesday),
        "Thursday" => Ok(Weekday::Thursday),
        "Friday" => Ok(Weekday::Friday),
        "Saturday" => Ok(Weekday::Saturday),
        "Sunday" => Ok(Weekday::Sunday),
        _ => Err(format!("unknown weekday {name:?}")),
    }
}

fn weekend_days<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<Weekday>, D::Error> {
    Vec::<String>::deserialize(input)?
        .into_iter()
        .map(|name| parse_weekday(&name).map_err(de::Error::custom))
        .collect()
}

fn optional_weekend_days<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<Option<Vec<Weekday>>, D::Error> {
    Option::<Vec<String>>::deserialize(input)?
        .map(|days| {
            days.into_iter()
                .map(|name| parse_weekday(&name).map_err(de::Error::custom))
                .collect()
        })
        .transpose()
}

impl PayrollTaxDates {
    fn weekend(&self, month: Date) -> &[Weekday] {
        if month.month() == 6
            && let Some(days) = &self.june_weekend_days_moved
        {
            return days;
        }
        &self.weekend_days_moved
    }
}

fn payroll_tax_rule(jurisdiction: &str) -> Result<(Date, &'static PayrollTaxDates), String> {
    static RULES: LazyLock<PayrollTaxRules> = LazyLock::new(|| {
        parse(include_str!("../pyfpa/au/data/payroll_tax.yaml")).expect("bundled payroll tax dates")
    });
    let key = jurisdiction.trim().to_uppercase();
    let rule = RULES.due_dates.get(&key).ok_or_else(|| {
        format!(
            "unknown jurisdiction {jurisdiction:?}; expected NSW, VIC, QLD, WA, SA, TAS, ACT or NT"
        )
    })?;
    Ok((RULES.reviewed_until, rule))
}

/// Find the payroll tax due date for the obligation month of an Australian monthly lodger.
pub fn payroll_tax_due_date(jurisdiction: &str, obligation: Date) -> Result<Date, String> {
    let (reviewed_until, rule) = payroll_tax_rule(jurisdiction)?;
    payroll_nominal(obligation, reviewed_until, rule)
}

fn payroll_nominal(
    obligation: Date,
    reviewed_until: Date,
    rule: &PayrollTaxDates,
) -> Result<Date, String> {
    let month = month_start(obligation);
    if month.last_of_month() > reviewed_until {
        return Err(format!(
            "{:04}-{:02} exceeds reviewed payroll tax dates",
            month.year(),
            month.month()
        ));
    }
    let following = month
        .checked_add(1.months())
        .ok()
        .ok_or("payroll tax due date is outside the calendar")?;
    if let Some(day) = rule
        .dated
        .get(&format!("{:04}-{:02}", month.year(), month.month()))
    {
        return Ok(*day);
    }
    let day = match month.month() {
        6 => rule.june_day,
        12 => rule.december_day,
        _ => None,
    }
    .unwrap_or(rule.monthly_day);
    let weekend = rule.weekend(month);
    let mut due = Date::new(following.year(), following.month(), day)
        .map_err(|_| "invalid bundled payroll tax due day")?;
    while weekend.contains(&due.weekday()) {
        due += 1.days();
    }
    Ok(due)
}

fn applies(label: &str, state: &str) -> bool {
    label.split(';').any(|part| {
        let Some((qualifier, _)) = part
            .split_once('(')
            .and_then(|(_, tail)| tail.split_once(')'))
        else {
            return !part.trim().eq_ignore_ascii_case("Western Australia Day") || state == "WA";
        };
        let listed = qualifier
            .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
            .any(|word| word == state);
        listed != qualifier.to_ascii_lowercase().contains("excluding")
    })
}

#[cfg(test)]
#[test]
fn holiday_qualifiers_are_local_to_each_part_of_the_label() {
    let mixed = "Reconciliation Day (ACT); Western Australia Day";
    assert!(applies(mixed, "ACT"));
    assert!(applies(mixed, "WA"));
    assert!(!applies(mixed, "SA"));
    assert!(!applies("King's Birthday (excluding WA and QLD)", "QLD"));
    assert!(applies("King's Birthday (excluding WA and QLD)", "NT"));
    assert!(applies("Good Friday", "VIC"));
}

pub(crate) fn payroll_dates(
    state: &str,
    month: Date,
) -> Result<(Date, Date, Date, &'static str), String> {
    let (reviewed, rule) = payroll_tax_rule(state)?;
    let nominal = payroll_nominal(month, reviewed, rule)?;
    let mut due = nominal;
    loop {
        let holiday = reviewed_holiday(due)?;
        if !rule.weekend(month).contains(&due.weekday())
            && !holiday.is_some_and(|label| applies(label, state))
        {
            return Ok((nominal, due, reviewed, &rule.source_url));
        }
        due += 1.days();
    }
}

/// The entity's PAYG withholding reporting category.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PaygWithholder {
    Small,
    Medium,
    Large,
}

/// Caller-established PAYG withholding lodgment arrangements.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaygDueRule {
    pub withholder: PaygWithholder,
    pub deferred_bas_payer: bool,
    #[serde(default)]
    pub channel: Channel,
    #[serde(default)]
    pub december_agent_date: bool,
}

impl PaygDueRule {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.withholder == PaygWithholder::Large {
            return Err("large withholders need explicit due dates".into());
        }
        if self.december_agent_date && self.deferred_bas_payer {
            return Err("december_agent_date cannot apply to a deferred BAS payer".into());
        }
        if self.december_agent_date && self.channel != Channel::Agent {
            return Err("december_agent_date applies only with the agent channel".into());
        }
        if self.channel != Channel::Original
            && !(self.december_agent_date
                || self.deferred_bas_payer
                    && (self.withholder == PaygWithholder::Small || self.channel == Channel::Agent))
        {
            return Err("use a lodgment channel for a small deferred BAS payer, a medium deferred BAS payer with the agent channel, or with december_agent_date".into());
        }
        Ok(())
    }

    /// Find the effective activity statement date for withholding on the given payday.
    pub fn due_date(&self, payday: Date) -> Result<Date, String> {
        next_business_day(self.nominal(payday)?)
    }

    pub(crate) fn nominal(&self, payday: Date) -> Result<Date, String> {
        self.validate()?;
        let month = month_start(payday);
        let quarter = quarter_end(month);
        let period = if self.withholder == PaygWithholder::Small {
            quarter
        } else {
            month
        };
        let cycle = if self.deferred_bas_payer && period == quarter {
            Cycle::Quarterly
        } else {
            Cycle::Monthly
        };
        activity_statement_nominal(period, cycle, self.channel, self.december_agent_date)
    }
}

/// Optional policies for generating deadlines in the payroll settlement command.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PayrollDueRules {
    pub payg_withholding: Option<PaygDueRule>,
    pub super_guarantee: Option<PayrollHolidayCalendar>,
    pub payroll_tax: Option<String>,
}

impl PayrollDueRules {
    pub(crate) fn components(&self) -> impl Iterator<Item = &'static str> {
        [
            (self.payg_withholding.is_some(), "payg_withholding"),
            (self.super_guarantee.is_some(), "super_guarantee"),
            (self.payroll_tax.is_some(), "payroll_tax"),
        ]
        .into_iter()
        .filter_map(|(configured, component)| configured.then_some(component))
    }

    /// Find a due date for a component with a configured policy.
    pub fn due_date(&self, component: &str, obligation: Date) -> Result<Option<Date>, String> {
        match component {
            "payg_withholding" => self
                .payg_withholding
                .map(|rule| rule.due_date(obligation))
                .transpose(),
            "super_guarantee" => self
                .super_guarantee
                .as_ref()
                .map(|calendar| {
                    calendar.validate()?;
                    super_guarantee_due_date(obligation, calendar)
                })
                .transpose(),
            "payroll_tax" => self
                .payroll_tax
                .as_deref()
                .map(|state| payroll_tax_due_date(state, obligation))
                .transpose(),
            _ => Ok(None),
        }
    }
}
