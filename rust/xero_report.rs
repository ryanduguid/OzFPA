//! Rows and controls from saved Xero report exports.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    io::ErrorKind,
    path::Path,
    sync::LazyLock,
};

use caseless::default_case_fold_str;
use chrono::NaiveDate;
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::{
    capital::PreciseSum,
    inputs::space,
    python_text::decimal_digit,
    score,
    xero_csv::{self, Row, quoted, quoted_list},
};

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
    totals
        .into_iter()
        .map(|(name, sum)| {
            let total = sum.total();
            if total.is_finite() {
                Ok((name, total))
            } else {
                Err(format!("non-finite total for {}", quoted(name)))
            }
        })
        .collect()
}

fn income_code(code: &str) -> bool {
    let decimal: String = code.chars().map(decimal_digit).collect();
    let digits = decimal.trim_start_matches('0');
    digits.len() == 3 && digits.starts_with('2') && digits.bytes().all(|byte| byte.is_ascii_digit())
}

/// Read a saved, UTF-8 Xero P&L or balance-sheet CSV.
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
    let report = match (column(&fields, "Account"), column(&fields, "Amount")) {
        (Some(_), Some(_)) if tracking => {
            return Err("tracking_comparison requires the standard P&L report layout".into());
        }
        (Some(account), Some(amount)) => XeroReport {
            rows: flat(&rows[1..], &fields, account, amount, path)?,
            period: String::new(),
        },
        _ => report(&rows, &fields, path, tracking)?,
    };
    if report.rows.is_empty() {
        Err(empty())
    } else {
        Ok(report)
    }
}

fn column(fields: &[&str], name: &str) -> Option<usize> {
    fields.iter().position(|field| *field == name)
}

fn amount(raw: Option<&str>, path: &Path, line: usize) -> Result<f64, String> {
    raw.and_then(xero_csv::amount).ok_or_else(|| {
        let value = raw.map_or_else(|| "None".into(), quoted);
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        format!("{name} line {line}: amount {value} is not a finite number")
    })
}

fn flat(
    rows: &[Row],
    fields: &[&str],
    name: usize,
    value: usize,
    path: &Path,
) -> Result<Vec<XeroRow>, String> {
    if fields.contains(&"") {
        return Err("unnamed Xero CSV columns".into());
    }
    if fields.iter().copied().collect::<HashSet<_>>().len() != fields.len() {
        return Err(format!(
            "duplicate Xero CSV columns: {}",
            quoted_list(fields.iter().copied())
        ));
    }
    let code = column(fields, "Code");
    let tracking = column(fields, "Tracking Option");
    rows.iter()
        .map(|row| {
            if row
                .cells
                .iter()
                .skip(fields.len())
                .any(|cell| !cell.trim_matches(space).is_empty())
            {
                return Err(format!(
                    "extra fields in Xero CSV row {}; quote any amount that contains a comma",
                    row.line
                ));
            }
            let name = row
                .cells
                .get(name)
                .map(|cell| cell.trim_matches(space))
                .unwrap_or_default();
            if name.is_empty() {
                return Err(format!("missing account in Xero CSV row {}", row.line));
            }
            let optional = |column: Option<usize>| {
                column
                    .and_then(|index| row.cells.get(index))
                    .map(|cell| cell.trim_matches(space))
                    .unwrap_or_default()
            };
            Ok(XeroRow {
                code: optional(code).into(),
                account: name.into(),
                amount: amount(row.cells.get(value).map(String::as_str), path, row.line)?,
                tracking_option: optional(tracking).into(),
            })
        })
        .collect()
}

const DERIVED: &[&str] = &[
    "gross profit",
    "net profit",
    "net loss",
    "net assets",
    "total",
];
const SECTIONS: &[&str] = &[
    "trading income",
    "income",
    "other income",
    "revenue",
    "cost of sales",
    "operating expenses",
    "expenses",
    "other expenses",
    "assets",
    "bank",
    "current assets",
    "non-current assets",
    "fixed assets",
    "liabilities",
    "current liabilities",
    "non-current liabilities",
    "equity",
];

static PERIOD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\A(?:\d{4}|(?:\d{1,2} )?",
        r"(?:Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|Jun(?:e)?|",
        r"Jul(?:y)?|Aug(?:ust)?|Sep(?:t(?:ember)?)?|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?)",
        r" \d{4})\z",
    ))
    .expect("Xero period expressions")
});

/// Parse a day only after checking the English Xero period grammar.
pub(crate) fn printed_day(heading: &str) -> Option<NaiveDate> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let (day, rest) = heading.split_once(' ')?;
    let (month, year) = rest.split_once(' ')?;
    let month = default_case_fold_str(month);
    let index = MONTHS.iter().position(|prefix| month.starts_with(prefix))?;
    let digits = |s: &str| s.chars().map(decimal_digit).collect::<String>();
    let year = digits(year).parse().ok()?;
    if year == 0 {
        return None;
    }
    NaiveDate::from_ymd_opt(year, index as u32 + 1, digits(day).parse().ok()?)
}

fn check_title_date(rows: &[Row], heading: &str, path: &Path) -> Result<(), String> {
    static AS_AT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\Aas at (.+)\z").expect("Xero title date"));
    let Some(column) = printed_day(heading) else {
        return Ok(());
    };
    for cell in rows.iter().flat_map(|row| &row.cells) {
        if let Some(stated) = AS_AT.captures(cell.trim_matches(space))
            && PERIOD.is_match(&stated[1])
            && let Some(title) = printed_day(&stated[1])
            && title != column
        {
            return Err(format!(
                "the report's title says as at {title}, but the column read is headed {} ({column}) in {}; export one balance date",
                quoted(heading),
                path.display()
            ));
        }
    }
    Ok(())
}

fn split_code(label: &str) -> (&str, &str) {
    if let Some((name, code)) = label
        .strip_suffix(')')
        .and_then(|text| text.rsplit_once(" ("))
        && !name.is_empty()
        && !name.contains('\n')
        && (1..=10).contains(&code.len())
        && code.bytes().all(|byte| byte.is_ascii_alphanumeric())
        && code.bytes().any(|byte| byte.is_ascii_digit())
    {
        (code, name)
    } else {
        ("", label)
    }
}

fn report(rows: &[Row], first: &[&str], path: &Path, tracking: bool) -> Result<XeroReport, String> {
    let (start, name) = rows.iter().enumerate().find_map(|(row, entry)| {
        entry.cells.iter().position(|cell| cell.trim_matches(space) == "Account").map(|column| (row, column))
    }).ok_or_else(|| format!(
        "expected columns 'Account' and 'Amount', or a Xero report header row containing 'Account', got {} in {}",
        quoted_list(first.iter().copied()), path.display(),
    ))?;
    let value = name + 1;
    let width = rows[start].cells.len();
    let columns: Vec<_> = rows[start]
        .cells
        .iter()
        .skip(value)
        .map(|cell| cell.trim_matches(space))
        .collect();
    if columns.first().is_none_or(|cell| cell.is_empty()) {
        return Err(format!(
            "no period column after 'Account' in {}",
            path.display()
        ));
    }
    let options = if tracking {
        if name != 0
            || default_case_fold_str(first.first().copied().unwrap_or_default())
                != "profit and loss"
        {
            return Err("tracking_comparison requires the standard P&L report layout".into());
        }
        let mut seen = HashSet::new();
        let mut options = Vec::with_capacity(columns.len());
        for option in &columns {
            let folded = default_case_fold_str(option);
            let unassigned = folded == "unassigned";
            if matches!(folded.as_str(), "" | "total" | "(untracked)") || !seen.insert(folded) {
                return Err(format!(
                    "ambiguous tracking columns {} in {}",
                    quoted_list(columns.iter().copied()),
                    path.display()
                ));
            }
            options.push(if unassigned { "" } else { option });
        }
        options
    } else {
        if columns.iter().any(|cell| !PERIOD.is_match(cell)) {
            return Err(format!(
                "unsupported report columns {} in {}; export a standard report with year, month or date headings. \
             For P&L tracking comparisons, set tracking_comparison=True after checking the source settings, \
             or reshape to Code,Account,Amount,Tracking Option.",
                quoted_list(columns.iter().copied()),
                path.display(),
            ));
        }
        check_title_date(&rows[..start], columns[0], path)?;
        vec![""]
    };

    let mut headings = HashSet::new();
    let mut sign = 1.0;
    let mut accounts = Vec::new();
    for row in &rows[start + 1..] {
        let cell = |index| {
            row.cells
                .get(index)
                .map(String::as_str)
                .unwrap_or_default()
                .trim_matches(space)
        };
        let label = match cell(name) {
            "" if name != 0 => cell(0),
            label => label,
        };
        let blank = row
            .cells
            .iter()
            .skip(value)
            .all(|cell| cell.trim_matches(space).is_empty());
        if !tracking
            && row
                .cells
                .iter()
                .skip(width)
                .any(|cell| !cell.trim_matches(space).is_empty())
        {
            return Err(format!(
                "extra fields in Xero report row {}; quote any amount that contains a comma",
                row.line,
            ));
        }
        if DERIVED.contains(&label.to_lowercase().as_str()) {
            continue;
        }
        if let Some(total) = label.strip_prefix("Total ") {
            if !headings.contains(&default_case_fold_str(total)) {
                return Err(format!(
                    "row {} reads as a subtotal, but no {} heading precedes it in {}; if it is a posting account, rename it",
                    quoted(label),
                    quoted(total),
                    path.display(),
                ));
            }
            continue;
        }
        // An unlabelled comparison-only row contributes nothing to the first period.
        if !tracking && label.is_empty() && cell(value).is_empty() {
            continue;
        }
        if cell(name).is_empty() && !blank {
            return Err(format!(
                "missing account in Xero report row {} in {}",
                row.line,
                path.display()
            ));
        }
        if label.is_empty() {
            continue;
        }
        let folded = default_case_fold_str(label);
        let section = folded.strip_prefix("less ").unwrap_or(&folded);
        let section_row = blank && SECTIONS.contains(&section);
        if tracking && !section_row {
            if row.cells.len() != width {
                return Err(format!(
                    "tracking row {} has the wrong number of columns in {}",
                    quoted(label),
                    path.display()
                ));
            }
            if blank {
                return Err(format!(
                    "tracking row {} has no amounts in {}",
                    quoted(label),
                    path.display()
                ));
            }
        }
        if blank {
            if section_row
                && row
                    .cells
                    .iter()
                    .take(value)
                    .filter(|cell| !cell.trim_matches(space).is_empty())
                    .count()
                    == 1
            {
                sign = if ["expense", "cost", "liabilit", "equity"]
                    .iter()
                    .any(|keyword| folded.contains(keyword))
                {
                    -1.0
                } else {
                    1.0
                };
            }
            if section != folded {
                headings.insert(section.to_owned());
            }
            headings.insert(folded);
            continue;
        }
        let (code, account) = split_code(label);
        for (index, option) in options.iter().enumerate() {
            accounts.push(XeroRow {
                code: code.into(),
                account: account.into(),
                amount: sign * amount(Some(cell(value + index)), path, row.line)?,
                tracking_option: (*option).into(),
            });
        }
    }
    Ok(XeroReport {
        rows: accounts,
        period: if tracking {
            String::new()
        } else {
            columns[0].to_owned()
        },
    })
}
