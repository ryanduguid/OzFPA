//! Estimate payroll expense and cash from monthly employment and effective-dated rates.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::inputs::{date, magnitude, name, parse, reviewed_until};
use crate::monthly::month_start;
use crate::payroll_events::PayrollMonth;
use crate::python_text::date_text;

const MONTHS: f64 = 12.0;

/// An employee or contractor with an inclusive employment window.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PayrollRole {
    pub name: String,
    pub annual_salary: f64,
    #[serde(default = "full_time")]
    pub fte: f64,
    #[serde(default = "nsw")]
    pub jurisdiction: String,
    pub start_month: Option<String>,
    pub end_month: Option<String>,
    #[serde(default)]
    pub bonus_pct: f64,
    /// Annual WPI/CPI review step rate (greater than `-1.0`; `0.0` disables escalation).
    #[serde(default)]
    pub annual_escalation_rate: f64,
    /// Calendar month (1 to 12; default `7` for July) on which annual escalation applies.
    #[serde(default = "default_escalation_month")]
    pub escalation_month: u32,
    #[serde(default)]
    pub contractor: bool,
    pub sg_eligible: Option<bool>,
}

fn default_escalation_month() -> u32 {
    7
}

fn full_time() -> f64 {
    1.0
}

fn nsw() -> String {
    String::from("NSW")
}

/// Employer-level rates and payroll tax registration.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PayrollAssumptions {
    pub workers_comp_rate: f64,
    pub annual_leave_weeks: f64,
    pub lsl_accrual_pct: f64,
    pub payroll_tax_registered: bool,
}

impl Default for PayrollAssumptions {
    fn default() -> Self {
        Self {
            workers_comp_rate: 0.02,
            annual_leave_weeks: 4.0,
            lsl_accrual_pct: 0.017,
            payroll_tax_registered: true,
        }
    }
}

/// A table with an optional last reviewed date. A missing or empty override uses the packaged table.
#[derive(Debug, Deserialize)]
pub struct PayrollRateTable<T> {
    #[serde(default, deserialize_with = "reviewed_until")]
    pub reviewed_until: Option<Date>,
    #[serde(alias = "schedule", alias = "jurisdictions")]
    pub entries: Vec<T>,
}

/// A super guarantee rate applying from an inclusive date.
#[derive(Debug, Deserialize)]
pub struct SuperGuaranteeRate {
    #[serde(alias = "from", deserialize_with = "date")]
    pub effective_from: Date,
    pub rate: f64,
}

/// A rate that applies once annual wages pass `above`.
#[derive(Debug, Deserialize)]
pub struct RateAbove {
    pub above: f64,
    pub rate: f64,
}

/// A jurisdiction's forecast threshold, deduction and rate from an inclusive date.
///
/// Wages above `deduction_taper_from`, `higher_rate`, any of `extra_rates` or `refuse_above`
/// are refused.
#[derive(Debug, Deserialize)]
pub struct PayrollTaxRate {
    pub jurisdiction: String,
    #[serde(alias = "from", deserialize_with = "date")]
    pub effective_from: Date,
    pub rate: f64,
    pub annual_threshold: f64,
    pub annual_deduction: Option<f64>,
    #[serde(default)]
    pub annual_rate_ramp_width: f64,
    #[serde(default)]
    pub deduction_taper_rate: f64,
    pub deduction_taper_from: Option<f64>,
    pub higher_rate: Option<RateAbove>,
    #[serde(default)]
    pub extra_rates: Vec<RateAbove>,
    pub refuse_above: Option<f64>,
}

/// The requested months, roles and optional overrides for a payroll forecast.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PayrollForecast {
    pub months: Vec<String>,
    pub roles: Vec<PayrollRole>,
    pub assumptions: Option<PayrollAssumptions>,
    pub sg_table: Option<PayrollRateTable<SuperGuaranteeRate>>,
    pub payroll_tax_table: Option<PayrollRateTable<PayrollTaxRate>>,
}

/// A monthly payroll forecast. Cash excludes the leave accrual.
#[derive(Debug, Serialize)]
pub struct PayrollForecastRow {
    #[serde(flatten)]
    pub payroll: PayrollMonth,
    pub leave_provisions: f64,
    pub total_cost: f64,
    pub total_cash: f64,
}

static SUPER: LazyLock<PayrollRateTable<SuperGuaranteeRate>> = LazyLock::new(|| {
    parse(include_str!("../pyfpa/au/data/super_guarantee.yaml")).expect("packaged super rates")
});
static TAX: LazyLock<PayrollRateTable<PayrollTaxRate>> = LazyLock::new(|| {
    parse(include_str!("../pyfpa/au/data/payroll_tax.yaml")).expect("packaged payroll tax rates")
});

fn fraction(value: f64, field: &str) -> Result<(), String> {
    magnitude(value, field)?;
    if value > 1.0 {
        return Err(format!("{field} must be between 0 and 1"));
    }
    Ok(())
}

struct MonthlyRole {
    start: Option<Date>,
    end: Option<Date>,
    anchor: Date,
    annual_salary: f64,
    fte: f64,
    bonus_pct: f64,
    annual_escalation_rate: f64,
    escalation_month: u32,
    contractor: bool,
    leave_rate: f64,
    sg_eligible: bool,
    jurisdiction: String,
}

fn escalation_steps(anchor: Date, period: Date, review_month: i8) -> u32 {
    if period <= anchor {
        return 0;
    }
    let first_year = i32::from(anchor.year()) + i32::from(anchor.month() >= review_month);
    let last_year = i32::from(period.year()) - i32::from(period.month() < review_month);
    u32::try_from(last_year - first_year + 1).unwrap_or(0)
}

impl MonthlyRole {
    fn prepare(role: &PayrollRole, leave_rate: f64, first_month: Date) -> Result<Self, String> {
        name(&role.name)?;
        magnitude(role.annual_salary, "annual_salary")?;
        fraction(role.fte, "fte")?;
        magnitude(role.bonus_pct, "bonus_pct")?;
        if !role.annual_escalation_rate.is_finite() || role.annual_escalation_rate <= -1.0 {
            return Err("annual_escalation_rate must be finite and greater than -1".into());
        }
        if !(1..=12).contains(&role.escalation_month) {
            return Err("escalation_month must be between 1 and 12".into());
        }
        let start = role.start_month.as_deref().map(month_start).transpose()?;
        let end = role.end_month.as_deref().map(month_start).transpose()?;
        if start.zip(end).is_some_and(|(start, end)| start > end) {
            return Err("start_month must not follow end_month".into());
        }
        if role.contractor && role.sg_eligible.is_none() {
            return Err("set sg_eligible after assessing the contractor's SG eligibility".into());
        }
        Ok(Self {
            start,
            end,
            anchor: start.unwrap_or(first_month),
            annual_salary: role.annual_salary,
            fte: role.fte,
            bonus_pct: role.bonus_pct,
            annual_escalation_rate: role.annual_escalation_rate,
            escalation_month: role.escalation_month,
            contractor: role.contractor,
            leave_rate,
            sg_eligible: role.sg_eligible != Some(false),
            jurisdiction: role.jurisdiction.trim().to_uppercase(),
        })
    }

    fn active(&self, month: Date) -> bool {
        self.start.is_none_or(|start| month >= start) && self.end.is_none_or(|end| month <= end)
    }

    fn monthly_amounts(&self, day: Date) -> (f64, f64, f64) {
        let scale = if self.annual_escalation_rate == 0.0 {
            1.0
        } else {
            let steps = escalation_steps(self.anchor, day, self.escalation_month as i8);
            if steps == 0 {
                1.0
            } else {
                (1.0 + self.annual_escalation_rate).powf(f64::from(steps))
            }
        };
        let salary = self.annual_salary * scale * self.fte / MONTHS;
        let bonus = salary * self.bonus_pct;
        let leave = if self.contractor {
            0.0
        } else {
            salary * self.leave_rate
        };
        (salary, bonus, leave)
    }
}

fn effective<T>(
    table: &PayrollRateTable<T>,
    day: Date,
    from: impl Fn(&T) -> Option<Date>,
    missing: impl FnOnce() -> String,
) -> Result<&T, String> {
    if let Some(until) = table.reviewed_until.filter(|until| day > *until) {
        return Err(format!(
            "the schedule was verified only to {}; re-verify it against its sources and extend reviewed_until before forecasting {day}",
            date_text((until.year().into(), until.month(), until.day()))
        ));
    }
    // For equal dates the Python lookup keeps the first supplied row.
    table
        .entries
        .iter()
        .rev()
        .filter_map(|entry| Some((from(entry)?, entry)))
        .filter(|(start, _)| *start <= day)
        .max_by_key(|(start, _)| *start)
        .map(|(_, entry)| entry)
        .ok_or_else(missing)
}

impl PayrollTaxRate {
    fn validate(&self) -> Result<(), String> {
        fraction(self.rate, "payroll tax rate")?;
        magnitude(self.annual_threshold, "annual_threshold")?;
        if let Some(deduction) = self.annual_deduction {
            magnitude(deduction, "annual_deduction")?;
        }
        magnitude(self.annual_rate_ramp_width, "annual_rate_ramp_width")?;
        fraction(self.deduction_taper_rate, "deduction_taper_rate")?;
        if let Some(from) = self.deduction_taper_from {
            magnitude(from, "deduction_taper_from")?;
        }
        if let Some(above) = self.refuse_above {
            magnitude(above, "refuse_above")?;
        }
        for step in self.higher_rate.iter().chain(&self.extra_rates) {
            magnitude(step.above, "above")?;
            fraction(step.rate, "payroll tax rate")?;
        }
        Ok(())
    }

    /// Annual wages above which this forecast does not calculate the tax.
    fn limit(&self) -> f64 {
        self.higher_rate
            .iter()
            .chain(&self.extra_rates)
            .map(|step| step.above)
            .chain(self.deduction_taper_from)
            .chain(self.refuse_above)
            .fold(f64::INFINITY, f64::min)
    }
}

fn tax_rate<'t>(
    table: &'t PayrollRateTable<PayrollTaxRate>,
    jurisdiction: &str,
    day: Date,
) -> Result<&'t PayrollTaxRate, String> {
    if !matches!(
        jurisdiction,
        "NSW" | "VIC" | "QLD" | "WA" | "SA" | "TAS" | "ACT" | "NT"
    ) {
        return Err(format!("unknown jurisdiction {jurisdiction:?}"));
    }
    effective(
        table,
        day,
        |entry| {
            (entry.jurisdiction.trim().to_uppercase() == jurisdiction)
                .then_some(entry.effective_from)
        },
        || format!("no {jurisdiction} payroll tax entry effective on {day}"),
    )
}

/// The jurisdictions with taxable wages so far, and each month's total across them.
#[derive(Default)]
struct TaxableWages<'a> {
    jurisdictions: BTreeSet<&'a str>,
    totals: Vec<(Date, f64)>,
}

impl TaxableWages<'_> {
    /// Refuse wages in 2 or more jurisdictions once any month passes their lowest threshold.
    fn require_apportionable(
        &self,
        table: &PayrollRateTable<PayrollTaxRate>,
    ) -> Result<(), String> {
        if self.jurisdictions.len() < 2 {
            return Ok(());
        }
        for &(day, total) in &self.totals {
            let mut lowest = f64::INFINITY;
            for jurisdiction in &self.jurisdictions {
                lowest = lowest.min(tax_rate(table, jurisdiction, day)?.annual_threshold);
            }
            if total * MONTHS - lowest > 0.005 {
                let states = self
                    .jurisdictions
                    .iter()
                    .copied()
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "interstate payroll tax is not modelled: wages in {states} pass ${lowest} a year in {:04}-{:02}, so each deduction must be apportioned by its share of Australian wages. Use each revenue office's calculator. Setting payroll_tax_registered to false removes payroll tax in every jurisdiction for the whole forecast, so do that only if the employer is not liable in any jurisdiction in any month",
                    day.year(),
                    day.month()
                ));
            }
        }
        Ok(())
    }
}

fn payroll_tax(
    table: &PayrollRateTable<PayrollTaxRate>,
    jurisdiction: &str,
    day: Date,
    wages: f64,
) -> Result<f64, String> {
    let entry = tax_rate(table, jurisdiction, day)?;
    magnitude(wages, "monthly payroll tax wages")?;
    let annualised = wages * MONTHS;
    if annualised <= entry.annual_threshold {
        return Ok(0.0);
    }
    // The half-cent stops float noise from moving wages at the limit past it.
    let limit = entry.limit();
    if limit.is_finite() && annualised - limit > 0.005 {
        return Err(format!(
            "{jurisdiction} payroll tax on annual wages above ${limit} needs a reduced deduction or further rate that this forecast does not calculate; use the revenue office's calculator"
        ));
    }
    let mut rate = entry.rate;
    let mut deduction = entry.annual_deduction.unwrap_or(entry.annual_threshold);
    // Wages past `deduction_taper_from` are refused above, so the deduction is still whole.
    let taper = if entry.deduction_taper_from.is_some() {
        0.0
    } else {
        entry.deduction_taper_rate
    };
    if entry.annual_rate_ramp_width > 0.0 || taper > 0.0 {
        let excess = if annualised.is_finite() {
            annualised - entry.annual_threshold
        } else {
            // Fuse the product and subtraction when the excess could still fit.
            wages.mul_add(MONTHS, -entry.annual_threshold)
        };
        if entry.annual_rate_ramp_width > 0.0 {
            rate *= (excess / entry.annual_rate_ramp_width).min(1.0);
        }
        if taper > 0.0 {
            deduction = (deduction - excess * taper).max(0.0);
        }
    }
    Ok((wages - deduction / MONTHS).max(0.0) * rate)
}

fn accumulate_roles<'a>(
    day: Date,
    roles: &'a [MonthlyRole],
    sg_rate: f64,
    payroll_tax_registered: bool,
    payroll: &mut PayrollMonth,
) -> (f64, BTreeMap<&'a str, f64>, Vec<&'a str>) {
    let mut leave_provisions = 0.0;
    let mut taxable = BTreeMap::new();
    let mut jurisdiction_order = Vec::new();
    for role in roles.iter().filter(|role| role.active(day)) {
        let (salary, bonus, leave) = role.monthly_amounts(day);
        let sg = if role.sg_eligible {
            (salary + bonus) * sg_rate
        } else {
            0.0
        };
        payroll.gross_wages += salary;
        payroll.bonuses += bonus;
        payroll.super_guarantee += sg;
        leave_provisions += leave;
        if payroll_tax_registered {
            let jurisdiction = role.jurisdiction.as_str();
            let total = taxable.entry(jurisdiction).or_insert_with(|| {
                jurisdiction_order.push(jurisdiction);
                0.0
            });
            *total = *total + salary + bonus + sg;
        }
    }
    (leave_provisions, taxable, jurisdiction_order)
}

fn forecast_month<'a>(
    day: Date,
    period: &str,
    roles: &'a [MonthlyRole],
    assumptions: PayrollAssumptions,
    sg_rate: f64,
    tax: &PayrollRateTable<PayrollTaxRate>,
    taxable_wages: &mut TaxableWages<'a>,
) -> Result<PayrollForecastRow, String> {
    let mut payroll = PayrollMonth {
        source_period: period.into(),
        gross_wages: 0.0,
        bonuses: 0.0,
        super_guarantee: 0.0,
        payroll_tax: 0.0,
        workers_comp: 0.0,
    };
    let (leave_provisions, taxable, jurisdiction_order) = accumulate_roles(
        day,
        roles,
        sg_rate,
        assumptions.payroll_tax_registered,
        &mut payroll,
    );
    taxable_wages.jurisdictions.extend(
        taxable
            .iter()
            .filter_map(|(key, wages)| (*wages > 0.0).then_some(*key)),
    );
    taxable_wages.totals.push((day, taxable.values().sum()));
    taxable_wages.require_apportionable(tax)?;
    for jurisdiction in jurisdiction_order {
        payroll.payroll_tax += payroll_tax(tax, jurisdiction, day, taxable[jurisdiction])?;
    }
    payroll.workers_comp = (payroll.gross_wages + payroll.bonuses) * assumptions.workers_comp_rate;
    let total_cash = payroll.gross_wages
        + payroll.bonuses
        + payroll.super_guarantee
        + payroll.payroll_tax
        + payroll.workers_comp;
    let total_cost = total_cash + leave_provisions;
    magnitude(total_cost, "total payroll cost")?;
    Ok(PayrollForecastRow {
        payroll,
        leave_provisions,
        total_cost,
        total_cash,
    })
}

fn resolve_rate_tables(
    input: &PayrollForecast,
) -> Result<
    (
        &PayrollRateTable<SuperGuaranteeRate>,
        &PayrollRateTable<PayrollTaxRate>,
    ),
    String,
> {
    let super_rates = input
        .sg_table
        .as_ref()
        .filter(|t| !t.entries.is_empty())
        .unwrap_or(&SUPER);
    let tax = input
        .payroll_tax_table
        .as_ref()
        .filter(|t| !t.entries.is_empty())
        .unwrap_or(&TAX);
    for entry in &super_rates.entries {
        magnitude(entry.rate, "super guarantee rate")?;
    }
    for entry in &tax.entries {
        entry.validate()?;
    }
    Ok((super_rates, tax))
}

/// Forecast payroll in the supplied month order. Both embedded schedules use the first day
/// of each month. Missing rates, expired schedules and wages above an entry's taper or further
/// rate return errors. So do taxable wages in 2 or more jurisdictions, unless every month's
/// annualised total is within the lowest threshold among them. The resulting payroll costs can
/// be passed to [crate::settlement_events].
pub fn payroll_forecast(input: &PayrollForecast) -> Result<Vec<PayrollForecastRow>, String> {
    let assumptions = input.assumptions.unwrap_or_default();
    fraction(assumptions.workers_comp_rate, "workers_comp_rate")?;
    magnitude(assumptions.annual_leave_weeks, "annual_leave_weeks")?;
    fraction(assumptions.lsl_accrual_pct, "lsl_accrual_pct")?;
    let leave_rate = assumptions.annual_leave_weeks / 52.0 + assumptions.lsl_accrual_pct;
    let Some(first_raw) = input.months.first() else {
        let fallback = Date::MIN;
        for role in &input.roles {
            MonthlyRole::prepare(role, leave_rate, fallback)?;
        }
        resolve_rate_tables(input)?;
        return Ok(Vec::new());
    };
    let first_month = month_start(first_raw)?;
    let roles = input
        .roles
        .iter()
        .map(|role| MonthlyRole::prepare(role, leave_rate, first_month))
        .collect::<Result<Vec<_>, _>>()?;
    let (super_rates, tax) = resolve_rate_tables(input)?;
    let mut seen = BTreeSet::new();
    let mut taxable_wages = TaxableWages::default();
    input
        .months
        .iter()
        .map(|period| {
            let day = month_start(period)?;
            if !seen.insert(day) {
                return Err(format!("duplicate payroll month {period}"));
            }
            let rate = effective(
                super_rates,
                day,
                |entry| Some(entry.effective_from),
                || format!("no rate effective on {day}"),
            )?
            .rate;
            forecast_month(
                day,
                period,
                &roles,
                assumptions,
                rate,
                tax,
                &mut taxable_wages,
            )
        })
        .collect()
}

/// Forecast monthly payroll from YAML or JSON options.
pub fn payroll_forecast_from_config(config: &str) -> Result<Vec<PayrollForecastRow>, String> {
    payroll_forecast(&parse(config)?)
}
