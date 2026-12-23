//! Forecast payroll deadlines from the same reviewed rule tables as Python.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use chrono::{Datelike, Days, Months, NaiveDate, Weekday};
use serde::Deserialize;

use crate::gst::{Channel, Cycle, activity_statement_nominal};
use crate::inputs::{date, parse};
use crate::tax_dates::{Due, next_business_day, reviewed_holiday};

/// Determines the business days and coverage for super guarantee deadlines.
pub trait PayrollBusinessCalendar {
    /// Count business days after the given day.
    fn add_business_days(&self, day: NaiveDate, count: u32) -> Result<NaiveDate, String>;

    /// Refuse dates outside the calendar's reviewed coverage.
    fn check_horizon(&self, day: NaiveDate) -> Result<(), String>;
}

/// Caller-supplied super calendar with whole-of-state or territory holidays.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PayrollHolidayCalendar {
    #[serde(deserialize_with = "date")]
    pub reviewed_from: NaiveDate,
    #[serde(deserialize_with = "date")]
    pub reviewed_until: NaiveDate,
    #[serde(deserialize_with = "holiday_dates")]
    pub holidays: BTreeSet<NaiveDate>,
}

fn holiday_dates<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<BTreeSet<NaiveDate>, D::Error> {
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

    pub(crate) fn is_business_day(&self, day: NaiveDate) -> Result<bool, String> {
        self.check_horizon(day)?;
        Ok(day.weekday().number_from_monday() <= 5 && !self.holidays.contains(&day))
    }
}

impl PayrollBusinessCalendar for PayrollHolidayCalendar {
    fn add_business_days(&self, mut day: NaiveDate, mut count: u32) -> Result<NaiveDate, String> {
        while count > 0 {
            day = day
                .succ_opt()
                .ok_or("super due date is outside the calendar")?;
            if self.is_business_day(day)? {
                count -= 1;
            }
        }
        Ok(day)
    }

    fn check_horizon(&self, day: NaiveDate) -> Result<(), String> {
        if !(self.reviewed_from..=self.reviewed_until).contains(&day) {
            return Err(format!("{day} falls outside the reviewed super calendar"));
        }
        Ok(())
    }
}

fn month_start(day: NaiveDate) -> NaiveDate {
    day.with_day(1).expect("first day of the month")
}

fn quarter_end(month: NaiveDate) -> NaiveDate {
    month
        .with_month(month.month().div_ceil(3) * 3)
        .expect("first day of the last month of a quarter")
}

#[derive(Deserialize)]
struct SuperRules {
    reviewed_until: NaiveDate,
    payday_super_from: NaiveDate,
    usual_period_business_days: u32,
    quarterly_due: BTreeMap<String, Due>,
    unresolved_business_days: BTreeMap<NaiveDate, String>,
}

static SUPER: LazyLock<SuperRules> = LazyLock::new(|| {
    parse(include_str!("../pyfpa/au/data/super_guarantee.yaml"))
        .expect("bundled super guarantee dates")
});

/// Weekdays the law does not settle as business days, for super only.
pub(crate) fn unresolved_business_days() -> &'static BTreeMap<NaiveDate, String> {
    &SUPER.unresolved_business_days
}

pub(crate) fn payday_terms(initial: bool) -> (NaiveDate, u32) {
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
    payday: NaiveDate,
    calendar: &dyn PayrollBusinessCalendar,
) -> Result<NaiveDate, String> {
    Ok(super_dates(payday, calendar, false)?.0)
}

pub(crate) fn super_dates(
    payday: NaiveDate,
    calendar: &dyn PayrollBusinessCalendar,
    initial: bool,
) -> Result<(NaiveDate, u32, NaiveDate), String> {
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
        let nominal = SUPER.quarterly_due[&period.format("%m").to_string()].after(period);
        let prior = nominal
            .pred_opt()
            .ok_or("super due date is outside the calendar")?;
        (calendar.add_business_days(prior, 1)?, 0)
    };
    calendar.check_horizon(due)?;
    Ok((due, days, SUPER.reviewed_until))
}

#[derive(Deserialize)]
struct PayrollTaxRules {
    reviewed_until: NaiveDate,
    due_dates: BTreeMap<String, PayrollTaxDates>,
}

#[derive(Deserialize)]
struct PayrollTaxDates {
    source_url: String,
    monthly_day: u32,
    december_day: Option<u32>,
    june_day: Option<u32>,
    weekend_days_moved: Vec<Weekday>,
    june_weekend_days_moved: Option<Vec<Weekday>>,
    #[serde(default)]
    dated: BTreeMap<String, NaiveDate>,
}

impl PayrollTaxDates {
    fn weekend(&self, month: NaiveDate) -> &[Weekday] {
        if month.month() == 6
            && let Some(days) = &self.june_weekend_days_moved
        {
            return days;
        }
        &self.weekend_days_moved
    }
}

fn payroll_tax_rule(jurisdiction: &str) -> Result<(NaiveDate, &'static PayrollTaxDates), String> {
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
pub fn payroll_tax_due_date(
    jurisdiction: &str,
    obligation: NaiveDate,
) -> Result<NaiveDate, String> {
    let (reviewed_until, rule) = payroll_tax_rule(jurisdiction)?;
    payroll_nominal(obligation, reviewed_until, rule)
}

fn payroll_nominal(
    obligation: NaiveDate,
    reviewed_until: NaiveDate,
    rule: &PayrollTaxDates,
) -> Result<NaiveDate, String> {
    let month = month_start(obligation);
    let following = month
        .checked_add_months(Months::new(1))
        .ok_or("payroll tax due date is outside the calendar")?;
    if following - Days::new(1) > reviewed_until {
        return Err(format!(
            "{} exceeds reviewed payroll tax dates",
            month.format("%Y-%m")
        ));
    }
    if let Some(day) = rule.dated.get(&month.format("%Y-%m").to_string()) {
        return Ok(*day);
    }
    let day = match month.month() {
        6 => rule.june_day,
        12 => rule.december_day,
        _ => None,
    }
    .unwrap_or(rule.monthly_day);
    let weekend = rule.weekend(month);
    let mut due = following
        .with_day(day)
        .ok_or("invalid bundled payroll tax due day")?;
    while weekend.contains(&due.weekday()) {
        due = due + Days::new(1);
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
    month: NaiveDate,
) -> Result<(NaiveDate, NaiveDate, NaiveDate, &'static str), String> {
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
        due = due + Days::new(1);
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
    pub fn due_date(&self, payday: NaiveDate) -> Result<NaiveDate, String> {
        next_business_day(self.nominal(payday)?)
    }

    pub(crate) fn nominal(&self, payday: NaiveDate) -> Result<NaiveDate, String> {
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
    pub fn due_date(
        &self,
        component: &str,
        obligation: NaiveDate,
    ) -> Result<Option<NaiveDate>, String> {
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
