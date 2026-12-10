//! Account amounts, mapping and control evidence from CSV sources.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use indexmap::{IndexMap, map::Entry};
use serde::Serialize;

use crate::{
    MappingRule,
    capital::{PreciseSum, precise_sum},
    entity::finite,
    inputs::space,
    xero_csv::{Row, amount, file_error, quoted, quoted_list, records},
};

/// Case-sensitive header names in a source CSV.
#[derive(Clone, Copy)]
pub struct AccountColumns<'a> {
    pub account: &'a str,
    pub amount: &'a str,
}

impl Default for AccountColumns<'_> {
    fn default() -> Self {
        Self {
            account: "Account",
            amount: "Amount",
        }
    }
}

/// Optional totals and the absolute and relative tolerances for each target.
#[derive(Clone, Copy)]
pub struct ReconciliationControls<'a> {
    pub expected: Option<&'a BTreeMap<String, f64>>,
    pub tolerance: f64,
    pub abs_tolerance: f64,
}

impl Default for ReconciliationControls<'_> {
    fn default() -> Self {
        Self {
            expected: None,
            tolerance: 0.0,
            abs_tolerance: 0.005,
        }
    }
}

impl ReconciliationControls<'_> {
    /// Require finite, non-negative absolute and relative tolerances.
    pub fn validate_tolerances(self) -> Result<(), String> {
        for (label, value) in [
            ("tolerance", self.tolerance),
            ("abs_tolerance", self.abs_tolerance),
        ] {
            finite(value, label)?;
            if value < 0.0 {
                return Err(format!("{label} must be non-negative"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct MappingCoverage {
    pub duplicates: Vec<String>,
    pub unmapped: Vec<String>,
    pub ignored: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ControlVariance {
    pub mapped: Option<f64>,
    pub expected: Option<f64>,
    pub variance: Option<f64>,
    pub variance_pct: Option<f64>,
    pub within_tolerance: bool,
}

#[derive(Debug, Serialize)]
pub struct AccountReconciliation {
    pub source_id: String,
    pub path: PathBuf,
    pub row_count: usize,
    pub source_total: f64,
    pub mapped_total: f64,
    pub mapped_totals: BTreeMap<String, f64>,
    #[serde(flatten)]
    pub coverage: MappingCoverage,
    pub expected_provided: bool,
    pub variances: BTreeMap<String, ControlVariance>,
    pub passed: bool,
}

#[derive(Debug, Serialize)]
pub struct FlatActuals {
    pub source_id: String,
    pub path: PathBuf,
    pub row_count: usize,
    pub periods: Vec<String>,
    #[serde(flatten)]
    pub coverage: MappingCoverage,
    pub missing_periods: Vec<String>,
    pub actuals: BTreeMap<String, BTreeMap<String, f64>>,
    pub passed: bool,
}

struct AccountRow {
    account: String,
    month: Option<u32>,
    amount: f64,
}

fn month_label(month: u32) -> String {
    format!("{:04}-{:02}", month / 12, month % 12 + 1)
}

fn month_number(value: &str, line: usize) -> Result<u32, String> {
    let invalid = || {
        format!(
            "period in source CSV row {line} must be a month written YYYY-MM, got {}",
            quoted(value)
        )
    };
    let (year, month) = value.split_once('-').ok_or_else(invalid)?;
    if year.len() != 4
        || month.len() != 2
        || !year
            .bytes()
            .chain(month.bytes())
            .all(|byte| byte.is_ascii_digit())
    {
        return Err(invalid());
    }
    let year: u32 = year.parse().map_err(|_| invalid())?;
    let month: u32 = month.parse().map_err(|_| invalid())?;
    if !(1..=12).contains(&month) {
        return Err(invalid());
    }
    if year == 0 {
        return Err("year must be in 1..9999, not 0".into());
    }
    Ok(year * 12 + month - 1)
}

/// Read a profit and loss CSV in posting order. Blank amounts mean zero.
/// A missing field, malformed quoted record or repeated account fails the import.
pub fn read_pl_csv(path: &Path) -> Result<IndexMap<String, f64>, String> {
    let text = fs::read_to_string(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!("P&L CSV not found: {}", path.display())
        } else {
            file_error(path, error)
        }
    })?;
    let mut amounts = IndexMap::new();
    visit_accounts(
        records(path, &text, true),
        AccountColumns::default(),
        None,
        "P&L",
        |account, _, raw, line| {
            let Entry::Vacant(slot) = amounts.entry(account.to_owned()) else {
                return Err(format!("duplicate account in P&L CSV: {}", quoted(account)));
            };
            slot.insert(posting_amount(raw).map_err(|e| format!("{e} in P&L CSV row {line}"))?);
            Ok(())
        },
    )?;
    Ok(amounts)
}

fn posting_amount(raw: Option<&str>) -> Result<f64, String> {
    let raw = raw.ok_or("missing amount field")?;
    amount(raw).ok_or_else(|| format!("invalid or non-finite amount {}", quoted(raw)))
}

fn account_rows(
    path: &Path,
    contents: Option<&str>,
    columns: AccountColumns<'_>,
    period: Option<&str>,
) -> Result<Vec<AccountRow>, String> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("csv"))
    {
        return Err("reconcile-source currently supports CSV files".into());
    }
    let text = match contents {
        Some(text) => Cow::Borrowed(text),
        None => Cow::Owned(fs::read_to_string(path).map_err(|error| file_error(path, error))?),
    };
    let mut result = Vec::new();
    visit_accounts(
        records(path, &text, false),
        columns,
        period,
        "source",
        |account, month, raw, _| {
            result.push(AccountRow {
                account: account.into(),
                month,
                amount: posting_amount(raw)?,
            });
            Ok(())
        },
    )?;
    Ok(result)
}

fn visit_accounts(
    mut rows: impl Iterator<Item = Result<Row, String>>,
    columns: AccountColumns<'_>,
    period: Option<&str>,
    kind: &str,
    mut visit: impl FnMut(&str, Option<u32>, Option<&str>, usize) -> Result<(), String>,
) -> Result<(), String> {
    let headers = rows
        .next()
        .transpose()?
        .map(|row| row.cells)
        .unwrap_or_default();
    let names = [Some(columns.account), period, Some(columns.amount)];
    let indices = names
        .into_iter()
        .flatten()
        .map(|name| headers.iter().position(|field| field == name))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| {
            format!(
                "expected columns {}, got {}",
                names
                    .into_iter()
                    .flatten()
                    .map(quoted)
                    .collect::<Vec<_>>()
                    .join(" and "),
                quoted_list(headers.iter().map(String::as_str)),
            )
        })?;
    if headers
        .iter()
        .any(|name| name.trim_matches(space).is_empty())
    {
        return Err(format!("unnamed {kind} CSV columns"));
    }
    if headers.iter().collect::<BTreeSet<_>>().len() != headers.len() {
        return Err(format!("duplicate {kind} CSV columns"));
    }
    let account_index = indices[0];
    let amount_index = indices[indices.len() - 1];
    let period_index = period.map(|_| indices[1]);
    for row in rows {
        let row = row?;
        if row.cells.len() > headers.len() {
            return Err(format!("extra fields in {kind} CSV row {}", row.line));
        }
        let account = row
            .cells
            .get(account_index)
            .map(|value| value.trim_matches(space))
            .unwrap_or_default();
        if account.is_empty() {
            if row
                .cells
                .iter()
                .any(|value| !value.trim_matches(space).is_empty())
            {
                return Err(format!("missing account in {kind} CSV row {}", row.line));
            }
            continue;
        }
        let month = period_index
            .map(|index| {
                month_number(
                    row.cells
                        .get(index)
                        .map(|value| value.trim_matches(space))
                        .unwrap_or_default(),
                    row.line,
                )
            })
            .transpose()?;
        visit(
            account,
            month,
            row.cells.get(amount_index).map(String::as_str),
            row.line,
        )?;
    }
    Ok(())
}

fn source_rules<'a>(
    source_id: &str,
    mappings: &'a [MappingRule],
) -> BTreeMap<&'a str, &'a MappingRule> {
    mappings
        .iter()
        .filter(|rule| rule.source_id == source_id)
        .map(|rule| (rule.source_value.as_str(), rule))
        .collect()
}

fn mapping_coverage(rows: &[AccountRow], rules: &BTreeMap<&str, &MappingRule>) -> MappingCoverage {
    let (mut seen, mut duplicates, mut unmapped, mut ignored) = (
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
    );
    for row in rows {
        let account = row.account.as_str();
        if !seen.insert((account, row.month)) {
            duplicates.insert(row.month.map_or_else(
                || account.to_owned(),
                |month| format!("{account} {}", month_label(month)),
            ));
        }
        match rules.get(account) {
            None => {
                unmapped.insert(account);
            }
            Some(rule) if rule.status == "ignored" => {
                ignored.insert(account);
            }
            Some(_) => {}
        }
    }
    MappingCoverage {
        duplicates: duplicates.into_iter().collect(),
        unmapped: unmapped.into_iter().map(str::to_owned).collect(),
        ignored: ignored.into_iter().map(str::to_owned).collect(),
    }
}

fn control_variance(
    target: &str,
    mapped: Option<f64>,
    expected: Option<f64>,
    controls: ReconciliationControls<'_>,
) -> Result<ControlVariance, String> {
    let variance = mapped
        .zip(expected)
        .map(|(actual, expected)| actual - expected);
    let variance_pct = variance
        .zip(expected)
        .filter(|(_, expected)| *expected != 0.0)
        .map(|(gap, expected)| gap / expected.abs());
    if let Some(gap) = variance {
        finite(gap, &format!("variance for {}", quoted(target)))?;
    }
    if let Some(gap) = variance_pct {
        finite(gap, &format!("relative variance for {}", quoted(target)))?;
    }
    let within_tolerance = variance.is_some_and(|gap| {
        format!("{:.9}", gap.abs())
            .parse::<f64>()
            .is_ok_and(|rounded| rounded <= controls.abs_tolerance)
            || (controls.tolerance > 0.0
                && variance_pct.is_some_and(|value| value.abs() <= controls.tolerance))
    });
    Ok(ControlVariance {
        mapped,
        expected,
        variance,
        variance_pct,
        within_tolerance,
    })
}

/// Reconcile a CSV against exact account rules and any supplied control totals.
///
/// Without controls, `passed` reports mapping coverage only.
pub fn reconcile_account_table(
    path: &Path,
    source_id: &str,
    mappings: &[MappingRule],
    columns: AccountColumns<'_>,
    controls: ReconciliationControls<'_>,
) -> Result<AccountReconciliation, String> {
    reconcile_account_csv(path, None, source_id, mappings, columns, controls)
        .map(|(reconciliation, _)| reconciliation)
}

pub(crate) fn reconcile_account_csv(
    path: &Path,
    contents: Option<&str>,
    source_id: &str,
    mappings: &[MappingRule],
    columns: AccountColumns<'_>,
    controls: ReconciliationControls<'_>,
) -> Result<(AccountReconciliation, Vec<String>), String> {
    controls.validate_tolerances()?;
    let empty = BTreeMap::new();
    let expected = controls.expected.unwrap_or(&empty);
    for (target, &value) in expected {
        finite(value, &format!("expected total for {}", quoted(target)))?;
    }
    let rows = account_rows(path, contents, columns, None)?;
    let source_total = precise_sum(rows.iter().map(|row| row.amount), "source total")?;
    let rules = source_rules(source_id, mappings);
    let coverage = mapping_coverage(&rows, &rules);
    let mut postings = IndexMap::<_, PreciseSum>::new();
    for row in &rows {
        if let Some(rule) = rules
            .get(row.account.as_str())
            .filter(|rule| rule.status == "mapped")
        {
            postings
                .entry(rule.target.as_str())
                .or_default()
                .add(row.amount, "mapped total")
                .map_err(|_| format!("mapped total for {} must be finite", quoted(&rule.target)))?;
        }
    }
    let mut mapped_totals = BTreeMap::new();
    let mut target_order = Vec::with_capacity(postings.len());
    let mut combined = PreciseSum::default();
    for (name, postings) in postings {
        let total = postings.total();
        combined.add(total, "mapped total")?;
        target_order.push(name.to_owned());
        mapped_totals.insert(name.to_owned(), total);
    }
    let mapped_total = combined.total();
    let targets: BTreeSet<_> = mapped_totals.keys().chain(expected.keys()).collect();
    let mut variances = BTreeMap::new();
    for target in targets {
        let line = control_variance(
            target,
            mapped_totals.get(target).copied(),
            expected.get(target).copied(),
            controls,
        )?;
        variances.insert(target.to_owned(), line);
    }
    let expected_provided = !expected.is_empty();
    let passed = coverage.duplicates.is_empty()
        && coverage.unmapped.is_empty()
        && (!expected_provided || variances.values().all(|line| line.within_tolerance));
    let reconciliation = AccountReconciliation {
        source_id: source_id.into(),
        path: path.into(),
        row_count: rows.len(),
        source_total,
        mapped_total,
        mapped_totals,
        coverage,
        expected_provided,
        variances,
        passed,
    };
    Ok((reconciliation, target_order))
}

/// Build the zero-filled monthly series for each mapped target in a CSV.
pub fn flat_actuals_table(
    path: &Path,
    source_id: &str,
    mappings: &[MappingRule],
    columns: AccountColumns<'_>,
    period_column: &str,
) -> Result<FlatActuals, String> {
    let rows = account_rows(path, None, columns, Some(period_column))?;
    let seen: BTreeSet<_> = rows.iter().filter_map(|row| row.month).collect();
    let first = *seen.first().ok_or("source CSV has no account rows")?;
    let last = *seen.last().ok_or("source CSV has no account rows")?;
    let periods: Vec<_> = (first..=last).map(month_label).collect();
    let missing_periods: Vec<_> = (first..=last)
        .filter(|month| !seen.contains(month))
        .map(month_label)
        .collect();
    let rules = source_rules(source_id, mappings);
    let coverage = mapping_coverage(&rows, &rules);
    let mut totals = IndexMap::<_, PreciseSum>::new();
    for row in &rows {
        if let Some((rule, month)) = rules
            .get(row.account.as_str())
            .zip(row.month)
            .filter(|(rule, _)| rule.status == "mapped")
        {
            totals
                .entry((rule.target.as_str(), month))
                .or_default()
                .add(row.amount, "monthly total")
                .map_err(|_| {
                    format!(
                        "{} total for {} must be finite",
                        month_label(month),
                        quoted(&rule.target)
                    )
                })?;
        }
    }
    let mut actuals = BTreeMap::new();
    for ((target, month), sum) in totals {
        let total = sum.total();
        let label = month_label(month);
        finite(total, &format!("{label} total for {}", quoted(target)))?;
        actuals
            .entry(target.to_owned())
            .or_insert_with(|| {
                periods
                    .iter()
                    .cloned()
                    .map(|month| (month, 0.0))
                    .collect::<BTreeMap<_, _>>()
            })
            .insert(label, total);
    }
    let passed = coverage.duplicates.is_empty()
        && coverage.unmapped.is_empty()
        && missing_periods.is_empty();
    Ok(FlatActuals {
        source_id: source_id.into(),
        path: path.into(),
        row_count: rows.len(),
        periods,
        coverage,
        missing_periods,
        actuals,
        passed,
    })
}
