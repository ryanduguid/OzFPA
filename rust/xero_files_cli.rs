use std::{collections::BTreeMap, ffi::OsString, path::Path};

use au_fpa_pack::{
    XeroReport, XeroRow, read_xero_budget, read_xero_budget_controls, read_xero_report,
    xero_reimport_from_file,
};
use indexmap::IndexMap;
use serde::Serialize;

use crate::{Report, json};

const REPORT: &str = "Usage: au-fpa-pack xero-report FILE.csv [--tracking-comparison] [--gst-exclusive-control AMOUNT]";
const BUDGET: &str =
    "Usage: au-fpa-pack xero-budget BUDGET.json ACCOUNTS.json [--controls FILE.json]";
const REIMPORT: &str = "Usage: au-fpa-pack xero-reimport COMPARISON.json";

#[derive(Serialize)]
struct ReportData<'a> {
    rows: &'a [XeroRow],
    period: &'a str,
    by_account: IndexMap<&'a str, f64>,
    by_tracking: IndexMap<&'a str, IndexMap<&'a str, f64>>,
}

impl<'a> ReportData<'a> {
    fn new(report: &'a XeroReport) -> Result<Self, String> {
        Ok(Self {
            rows: &report.rows,
            period: &report.period,
            by_account: report.by_account()?,
            by_tracking: report.by_tracking()?,
        })
    }
}

#[derive(Serialize)]
struct ControlledReport<'a> {
    #[serde(flatten)]
    report: ReportData<'a>,
    gst_inclusive: Option<bool>,
}

#[derive(Serialize)]
struct BudgetData<'a> {
    budget_id: &'a str,
    description: &'a str,
    budget_type: &'a str,
    periods: &'a [String],
    reports: BTreeMap<&'a str, ReportData<'a>>,
    gst_inclusive: Option<bool>,
}

fn report_options(args: &[OsString]) -> Result<(bool, Option<f64>), &'static str> {
    let mut tracking = false;
    let mut control = None;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--tracking-comparison") if !tracking => tracking = true,
            Some("--gst-exclusive-control") if control.is_none() => {
                let amount = args
                    .next()
                    .and_then(|value| value.to_str()?.parse::<f64>().ok())
                    .filter(|value| value.is_finite() && *value > 0.0)
                    .ok_or("--gst-exclusive-control requires a positive finite amount")?;
                control = Some(amount);
            }
            _ => return Err(REPORT),
        }
    }
    Ok((tracking, control))
}

pub(crate) fn report(args: &[OsString]) -> Report {
    let (file, options) = match args {
        [flag] if flag == "--help" || flag == "-h" => return Ok(REPORT.into()),
        [file, options @ ..] => (file, options),
        [] => return Err(REPORT.into()),
    };
    let (tracking, control) = report_options(options)?;
    let report = read_xero_report(Path::new(file), tracking)?;
    let data = ReportData::new(&report)?;
    match control {
        Some(amount) => json(ControlledReport {
            report: data,
            gst_inclusive: report.gst_inclusive(Some(amount)),
        }),
        None => json(data),
    }
}

pub(crate) fn budget(args: &[OsString]) -> Result<String, Box<dyn std::error::Error>> {
    let (budget, accounts, controls) = match args {
        [flag] if flag == "--help" || flag == "-h" => return Ok(BUDGET.into()),
        [budget, accounts] => (budget, accounts, None),
        [budget, accounts, flag, controls] if flag == "--controls" => {
            (budget, accounts, Some(controls))
        }
        _ => return Err(BUDGET.into()),
    };
    let budget = read_xero_budget(Path::new(budget), Path::new(accounts))?;
    let gst_inclusive = if let Some(controls) = controls {
        let controls = read_xero_budget_controls(Path::new(controls))?;
        budget.gst_inclusive(&controls)?
    } else {
        None
    };
    let mut reports = BTreeMap::new();
    for (period, report) in &budget.reports {
        reports.insert(period.as_str(), ReportData::new(report)?);
    }
    Ok(serde_json::to_string(&BudgetData {
        budget_id: &budget.budget_id,
        description: &budget.description,
        budget_type: &budget.budget_type,
        periods: &budget.periods,
        reports,
        gst_inclusive,
    })?)
}

pub(crate) fn reimport(args: &[OsString]) -> Result<String, Box<dyn std::error::Error>> {
    match args {
        [flag] if flag == "--help" || flag == "-h" => Ok(REIMPORT.into()),
        [file] => Ok(serde_json::to_string(&xero_reimport_from_file(
            Path::new(file),
        )?)?),
        _ => Err(REIMPORT.into()),
    }
}
