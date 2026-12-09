use std::{collections::BTreeMap, ffi::OsString, path::Path};

use au_fpa_pack::{
    XeroReport, XeroRow, read_xero_budget, read_xero_budget_controls, read_xero_report,
    xero_reimport_from_file,
};
use indexmap::IndexMap;
use serde::Serialize;

const REPORT: &str = "Usage: au-fpa-pack xero-report FILE.csv [--tracking-comparison]";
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
struct BudgetData<'a> {
    budget_id: &'a str,
    description: &'a str,
    budget_type: &'a str,
    periods: &'a [String],
    reports: BTreeMap<&'a str, ReportData<'a>>,
    gst_inclusive: Option<bool>,
}

pub(crate) fn report(args: &[OsString]) -> Result<String, Box<dyn std::error::Error>> {
    let (file, tracking) = match args {
        [flag] if flag == "--help" || flag == "-h" => return Ok(REPORT.into()),
        [file] => (file, false),
        [file, flag] if flag == "--tracking-comparison" => (file, true),
        _ => return Err(REPORT.into()),
    };
    let report = read_xero_report(Path::new(file), tracking)?;
    Ok(serde_json::to_string(&ReportData::new(&report)?)?)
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
    let reports = budget
        .reports
        .iter()
        .map(|(period, report)| Ok((period.as_str(), ReportData::new(report)?)))
        .collect::<Result<_, String>>()?;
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
