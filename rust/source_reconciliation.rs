//! Account amounts, mapping and control evidence from CSV sources.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
};

use bigdecimal::BigDecimal;
use indexmap::IndexMap;
use serde::Serialize;

use crate::{MappingRule, entity::finite, xero_csv::quoted};

#[path = "source_reconciliation_csv.rs"]
mod csv;

pub use csv::read_pl_csv;
use csv::{AccountRow, account_rows, month_label};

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
    /// Original decimal postings less the control, rounded once for display.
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

fn apply_rules<'a>(
    rows: &[AccountRow],
    source_id: &str,
    mappings: &'a [MappingRule],
    mut post: impl FnMut(&AccountRow, Option<&'a str>) -> Result<(), String>,
) -> Result<MappingCoverage, String> {
    crate::lineage_registry::check_source_id(source_id)?;
    let mut rules = HashMap::new();
    for rule in mappings.iter().filter(|rule| rule.source_id == source_id) {
        let (account, target) = rule.checked_mapping()?;
        if rules.insert(account, target).is_some() {
            return Err(format!(
                "duplicate mapping key: {source_id}:{}",
                quoted(account)
            ));
        }
    }
    let (mut seen, mut duplicates, mut unmapped, mut ignored) = (
        HashSet::with_capacity(rows.len()),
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
        let target = match rules.get(account) {
            None => {
                unmapped.insert(account);
                None
            }
            Some(None) => {
                ignored.insert(account);
                None
            }
            Some(target) => *target,
        };
        post(row, target)?;
    }
    Ok(MappingCoverage {
        duplicates: duplicates.into_iter().collect(),
        unmapped: unmapped.into_iter().map(str::to_owned).collect(),
        ignored: ignored.into_iter().map(str::to_owned).collect(),
    })
}

fn decimal(value: f64) -> BigDecimal {
    // Match Python's str(float): closest shortest decimal, even last digit on a tie.
    ryu::Buffer::new()
        .format_finite(value)
        .parse()
        .expect("finite decimal")
}

pub(crate) fn ledger_amount(value: f64, text: &str, negative: bool) -> Result<BigDecimal, String> {
    let bad = || "control amount out of range".to_string();
    // Keep tiny postings for zero-tolerance controls. Limit how many zeroes
    // a short exponent can add when the input already rounds to binary zero.
    if value == 0.0 {
        let (digits, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
        if !digits.bytes().any(|b| matches!(b, b'1'..=b'9')) {
            return Ok(BigDecimal::default());
        }
        if exponent.parse::<i64>().map_err(|_| bad())? < -1024 {
            return Err(bad());
        }
    }
    let amount: BigDecimal = text.parse().map_err(|_| bad())?;
    Ok(if negative { -amount } else { amount })
}

fn display(amount: &BigDecimal) -> f64 {
    amount.to_string().parse().expect("decimal amount")
}

// The halfway point from the largest finite binary64 value to 2^1024.
// Retain the existing refusal of intermediate overflow even on cancellation.
fn add(total: &mut BigDecimal, amount: &BigDecimal) -> Result<(), ()> {
    use bigdecimal::num_bigint::BigInt;
    use std::sync::LazyLock;
    static OVERFLOW: LazyLock<(BigDecimal, BigDecimal)> = LazyLock::new(|| {
        let limit =
            BigDecimal::from((BigInt::from(1) << 1024usize) - (BigInt::from(1) << 970usize));
        (-&limit, limit)
    });
    *total += amount;
    if *total <= OVERFLOW.0 || *total >= OVERFLOW.1 {
        return Err(());
    }
    Ok(())
}

fn control_variance(
    target: &str,
    mapped: Option<f64>,
    expected: Option<f64>,
    posted: Option<&BigDecimal>,
    controls: ReconciliationControls<'_>,
) -> Result<ControlVariance, String> {
    let (variance, variance_pct, within_tolerance) =
        if let Some((actual, expected)) = posted.zip(expected) {
            let reference = decimal(expected);
            let gap = actual - &reference;
            let limit =
                decimal(controls.abs_tolerance).max(decimal(controls.tolerance) * reference.abs());
            let ratio = (expected != 0.0).then(|| display(&(&gap / reference.abs())));
            (Some(display(&gap)), ratio, gap.abs() <= limit)
        } else {
            (None, None, false)
        };
    if let Some(gap) = variance {
        finite(gap, &format!("variance for {}", quoted(target)))?;
    }
    if let Some(gap) = variance_pct {
        finite(gap, &format!("relative variance for {}", quoted(target)))?;
    }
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

fn build_variances(
    mapped_totals: &BTreeMap<String, f64>,
    expected: &BTreeMap<String, f64>,
    postings: &IndexMap<&str, BigDecimal>,
    controls: ReconciliationControls<'_>,
) -> Result<BTreeMap<String, ControlVariance>, String> {
    let targets: BTreeSet<_> = mapped_totals.keys().chain(expected.keys()).collect();
    let mut variances = BTreeMap::new();
    for target in targets {
        let line = control_variance(
            target,
            mapped_totals.get(target).copied(),
            expected.get(target).copied(),
            postings.get(target.as_str()),
            controls,
        )?;
        variances.insert(target.to_owned(), line);
    }
    Ok(variances)
}

type PostingSummary = (BTreeMap<String, f64>, Vec<String>, f64);

fn summarize_postings(postings: &IndexMap<&str, BigDecimal>) -> Result<PostingSummary, String> {
    let mut mapped_totals = BTreeMap::new();
    let mut target_order = Vec::with_capacity(postings.len());
    let mut combined = BigDecimal::default();
    for (&name, total) in postings {
        add(&mut combined, total).map_err(|_| "mapped total must be finite")?;
        target_order.push(name.to_owned());
        mapped_totals.insert(name.to_owned(), display(total));
    }
    Ok((mapped_totals, target_order, display(&combined)))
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
    let mut source = BigDecimal::default();
    let mut postings = IndexMap::<_, BigDecimal>::new();
    let coverage = apply_rules(&rows, source_id, mappings, |row, target| {
        add(&mut source, &row.amount).map_err(|_| "source total must be finite")?;
        if let Some(target) = target {
            add(postings.entry(target).or_default(), &row.amount)
                .map_err(|_| format!("mapped total for {} must be finite", quoted(target)))?;
        }
        Ok(())
    })?;
    let (mapped_totals, target_order, mapped_total) = summarize_postings(&postings)?;
    let variances = build_variances(&mapped_totals, expected, &postings, controls)?;
    let expected_provided = !expected.is_empty();
    let passed = coverage.duplicates.is_empty()
        && coverage.unmapped.is_empty()
        && (!expected_provided || variances.values().all(|line| line.within_tolerance));
    Ok((
        AccountReconciliation {
            source_id: source_id.into(),
            path: path.into(),
            row_count: rows.len(),
            source_total: display(&source),
            mapped_total,
            mapped_totals,
            coverage,
            expected_provided,
            variances,
            passed,
        },
        target_order,
    ))
}

fn zero_filled_actuals(
    periods: &[String],
    totals: IndexMap<(&str, u32), BigDecimal>,
) -> BTreeMap<String, BTreeMap<String, f64>> {
    let mut actuals = BTreeMap::new();
    for ((target, month), sum) in totals {
        let total = display(&sum);
        let label = month_label(month);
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
    actuals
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
    let mut totals = IndexMap::<_, BigDecimal>::new();
    let coverage = apply_rules(&rows, source_id, mappings, |row, target| {
        if let Some((target, month)) = target.zip(row.month) {
            add(totals.entry((target, month)).or_default(), &row.amount).map_err(|_| {
                format!(
                    "{} total for {} must be finite",
                    month_label(month),
                    quoted(target)
                )
            })?;
        }
        Ok(())
    })?;
    let actuals = zero_filled_actuals(&periods, totals);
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
