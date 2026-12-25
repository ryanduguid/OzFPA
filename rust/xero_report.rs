//! Rows and controls from saved Xero report exports.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::Path,
};

use caseless::default_case_fold_str;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::{
    capital::PreciseSum,
    inputs::space,
    python_text::decimal_digit,
    score,
    xero_csv::{self, quoted},
};

#[path = "xero_report_parse.rs"]
mod parse;
#[path = "xero_tb_v1.rs"]
mod tb_v1;

pub(crate) use parse::printed_day;
use parse::{column, flat, report};

/// A posting with the sign used by OzFPA's Xero reports.
#[derive(Debug, Serialize)]
pub struct XeroRow {
    pub code: String,
    pub account: String,
    pub amount: f64,
    pub tracking_option: String,
}

/// The posting order from one report period or explicit tracking comparison.
#[derive(Debug, Default, Serialize)]
pub struct XeroReport {
    pub rows: Vec<XeroRow>,
    /// Heading of the amount column read. Flat exports and tracking comparisons have none.
    pub period: String,
}

/// One account code, its display name and the tracking options in an export.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct XeroAccountIdentity {
    pub code: String,
    pub name: String,
    pub tracking_options: Vec<String>,
}

impl XeroReport {
    /// Sum all postings under their display names, in first-seen account order.
    ///
    /// # Errors
    ///
    /// Returns an error if the running total of an account is non-finite.
    pub fn by_account(&self) -> Result<IndexMap<&str, f64>, String> {
        let mut totals = IndexMap::new();
        for row in &self.rows {
            accumulate(&mut totals, row)?;
        }
        finish_totals(totals)
    }

    /// Sum all postings by tracking option and account, in first-seen order.
    ///
    /// # Errors
    ///
    /// Returns an error if the running total of an account is non-finite.
    pub fn by_tracking(&self) -> Result<IndexMap<&str, IndexMap<&str, f64>>, String> {
        let mut splits = IndexMap::new();
        for row in &self.rows {
            let option = if row.tracking_option.is_empty() {
                "(untracked)"
            } else {
                &row.tracking_option
            };
            accumulate(splits.entry(option).or_default(), row)?;
        }
        splits
            .into_iter()
            .map(|(option, totals)| Ok((option, finish_totals(totals)?)))
            .collect()
    }

    /// Return the names and sorted tracking options for each exact account code.
    ///
    /// # Errors
    ///
    /// Returns an error for missing or ambiguous account codes and names.
    pub fn account_identities(&self) -> Result<Vec<XeroAccountIdentity>, String> {
        let mut accounts = BTreeMap::new();
        for row in &self.rows {
            let code = row.code.trim_matches(space);
            if code.is_empty() || code != row.code || row.account.trim_matches(space).is_empty() {
                return Err("re-import comparison requires an account code and name".into());
            }
            let (name, options) = accounts
                .entry(code)
                .or_insert_with(|| (row.account.as_str(), BTreeSet::new()));
            if *name != row.account {
                return Err(format!("ambiguous account name for code: {code}"));
            }
            options.insert(row.tracking_option.as_str());
        }
        Ok(accounts
            .into_iter()
            .map(|(code, (name, tracking_options))| XeroAccountIdentity {
                code: code.into(),
                name: name.into(),
                tracking_options: tracking_options.into_iter().map(str::to_owned).collect(),
            })
            .collect())
    }

    /// Compare report revenue with a caller-supplied GST-exclusive control.
    /// Returns `None` when the basis cannot be determined.
    #[must_use]
    pub fn gst_inclusive(&self, control: Option<f64>) -> Option<bool> {
        let control = control.filter(|value| *value > 0.0)?;
        let mut income = self
            .rows
            .iter()
            .filter(|row| {
                row.amount > 0.0
                    && (income_code(&row.code) || {
                        let name = default_case_fold_str(&row.account);
                        ["sales", "revenue", "interest income"]
                            .iter()
                            .any(|keyword| name.contains(keyword))
                    })
            })
            .map(|row| row.amount)
            .peekable();
        income.peek()?;
        let total = score::sum(income);
        if (total - control).abs() / control < 0.01 {
            return Some(false);
        }
        let inclusive = control * 1.1;
        ((total - inclusive).abs() / inclusive < 0.01).then_some(true)
    }
}

fn accumulate<'a>(
    totals: &mut IndexMap<&'a str, PreciseSum>,
    row: &'a XeroRow,
) -> Result<(), String> {
    totals
        .entry(&row.account)
        .or_default()
        .add(row.amount, "Xero account total")
        .map_err(|_| format!("non-finite total for {}", quoted(&row.account)))
}

fn finish_totals(totals: IndexMap<&str, PreciseSum>) -> Result<IndexMap<&str, f64>, String> {
    Ok(totals
        .into_iter()
        .map(|(name, sum)| (name, sum.total()))
        .collect())
}

fn income_code(code: &str) -> bool {
    let decimal: String = code.chars().map(decimal_digit).collect();
    let digits = decimal.trim_start_matches('0');
    digits.len() == 3 && digits.starts_with('2') && digits.bytes().all(|byte| byte.is_ascii_digit())
}

/// Read a saved, UTF-8 Xero P&L, balance-sheet or canonical `xero-tb-csv.v1` trial-balance CSV.
///
/// Set `tracking_comparison` for a standard P&L whose amount columns hold
/// tracking options. Otherwise use the first period of a report export.
///
/// # Errors
///
/// Returns an error for an unreadable, ambiguous or malformed report.
pub fn read_xero_report(path: &Path, tracking_comparison: bool) -> Result<XeroReport, String> {
    read_report(path, tracking_comparison, |path| fs::read_to_string(path))
}

pub(crate) fn read_report(
    path: &Path,
    tracking: bool,
    read: impl FnOnce(&Path) -> std::io::Result<String>,
) -> Result<XeroReport, String> {
    let text = read(path).map_err(|error| {
        if error.kind() == ErrorKind::NotFound {
            format!("Xero report not found: {}", path.display())
        } else {
            xero_csv::file_error(path, error)
        }
    })?;
    let rows: Vec<_> = xero_csv::parse(path, &text, false)?
        .into_iter()
        .filter(|row| {
            row.cells
                .iter()
                .any(|cell| !cell.trim_matches(space).is_empty())
        })
        .collect();
    let empty = || format!("no rows parsed from {}", path.display());
    let first = rows.first().ok_or_else(empty)?;
    let fields: Vec<_> = first
        .cells
        .iter()
        .map(|cell| cell.trim_matches(space))
        .collect();
    let report = if tb_v1::is_candidate(&fields) {
        tb_v1::parse(&rows[1..], &fields, path, tracking)?
    } else {
        match (column(&fields, "Account"), column(&fields, "Amount")) {
            (Some(_), Some(_)) if tracking => {
                return Err("tracking_comparison requires the standard P&L report layout".into());
            }
            (Some(account), Some(amount)) => XeroReport {
                rows: flat(&rows[1..], &fields, account, amount, path)?,
                period: String::new(),
            },
            _ => report(&rows, &fields, path, tracking)?,
        }
    };
    if report.rows.is_empty() {
        Err(empty())
    } else {
        Ok(report)
    }
}
