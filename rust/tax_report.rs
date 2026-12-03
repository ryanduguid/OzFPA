//! Report dated obligations and group scheduled amounts by payment month.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::capital::PreciseSum;
use crate::entity::finite;
use crate::inputs::{date, iso_date, non_null, parse};
use crate::settlement::Event;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scheduled {
    #[serde(alias = "quarter")]
    period_label: String,
    #[serde(deserialize_with = "date")]
    due_date: NaiveDate,
    #[serde(default, deserialize_with = "iso_date")]
    nominal_due_date: Option<NaiveDate>,
    amount: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReportInput {
    #[serde(default, deserialize_with = "non_null")]
    bas: Vec<Scheduled>,
    #[serde(default, deserialize_with = "non_null")]
    payg_instalments: Vec<Scheduled>,
    #[serde(default, deserialize_with = "non_null")]
    payroll: Vec<Event>,
    #[serde(default, deserialize_with = "non_null")]
    fbt: Vec<Scheduled>,
    #[serde(default, deserialize_with = "non_null")]
    company_tax: Vec<Scheduled>,
}

/// A payment or refund listed by due date, obligation and period.
#[derive(Debug, Serialize)]
pub struct TaxRow {
    pub due_date: NaiveDate,
    pub obligation: &'static str,
    pub period: String,
    pub amount: f64,
    pub nominal_due_date: Option<NaiveDate>,
}

/// List the supplied tax schedules and group payroll taxes and super by
/// component and due date. The report retains any supplied nominal dates.
pub fn tax_report(config: &str) -> Result<Vec<TaxRow>, String> {
    let input: ReportInput = parse(config)?;
    let mut report = Vec::new();
    for (obligation, rows) in [
        ("GST (BAS)", input.bas),
        ("PAYG instalment", input.payg_instalments),
        ("FBT", input.fbt),
        ("Company income tax", input.company_tax),
    ] {
        for row in rows {
            finite(row.amount, obligation)?;
            report.push(TaxRow {
                due_date: row.due_date,
                obligation,
                period: row.period_label,
                amount: row.amount,
                nominal_due_date: row.nominal_due_date,
            });
        }
    }
    let mut payroll = BTreeMap::new();
    for event in &input.payroll {
        event.validate()?;
        let obligation = match event.component.as_str() {
            "payg_withholding" => "PAYG withholding",
            "super_guarantee" => "Super guarantee",
            "payroll_tax" => "Payroll tax",
            _ => continue,
        };
        let period = event.source_period.as_str();
        let (first, last, total) = payroll
            .entry((obligation, event.due_date))
            .or_insert_with(|| (period, period, PreciseSum::default()));
        *first = (*first).min(period);
        *last = (*last).max(period);
        total.add(event.amount, obligation)?;
    }
    for ((obligation, due_date), (first, last, total)) in payroll {
        let amount = total.total();
        finite(amount, obligation)?;
        report.push(TaxRow {
            due_date,
            obligation,
            period: if first == last {
                first.into()
            } else {
                format!("{first} to {last}")
            },
            amount,
            nominal_due_date: None,
        });
    }
    report.sort_by(|a, b| {
        (a.due_date, a.obligation, &a.period).cmp(&(b.due_date, b.obligation, &b.period))
    });
    Ok(report)
}

#[derive(Deserialize)]
struct Payment {
    #[serde(deserialize_with = "date")]
    due_date: NaiveDate,
    amount: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PaymentsInput {
    #[serde(deserialize_with = "non_null")]
    schedule: Vec<Payment>,
}

/// Total the supplied signed payments by due month for `income_tax.payments`.
/// Keep small payments and credits when large amounts cancel.
pub fn payments_by_month(config: &str) -> Result<BTreeMap<String, f64>, String> {
    let input: PaymentsInput = parse(config)?;
    let mut totals = BTreeMap::<_, PreciseSum>::new();
    for row in input.schedule {
        let key = row.due_date.format("%Y-%m").to_string();
        totals
            .entry(key)
            .or_default()
            .add(row.amount, "monthly tax payments")?;
    }
    totals
        .into_iter()
        .map(|(month, sum)| {
            let amount = sum.total();
            finite(amount, "monthly tax payments")?;
            Ok((month, amount))
        })
        .collect()
}
