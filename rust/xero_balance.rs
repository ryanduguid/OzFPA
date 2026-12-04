//! The flat and report-style Xero balance sheet layouts used for cash intake.

use std::{collections::HashSet, path::Path, sync::LazyLock};

use caseless::default_case_fold_str;
use regex::Regex;

use crate::{
    inputs::space,
    xero_csv::{self, Row, quoted, quoted_list},
};

pub(crate) struct Account {
    pub code: String,
    pub name: String,
    pub amount: f64,
}

pub(crate) fn read(path: &Path) -> Result<Vec<Account>, String> {
    if !path.exists() {
        return Err(format!("Xero report not found: {}", path.display()));
    }
    let rows: Vec<_> = xero_csv::read(path, false)?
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
    let result = match (column(&fields, "Account"), column(&fields, "Amount")) {
        (Some(account), Some(amount)) => flat(&rows[1..], &fields, account, amount, path)?,
        _ => report(&rows, &fields, path)?,
    };
    if result.is_empty() {
        Err(empty())
    } else {
        Ok(result)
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
) -> Result<Vec<Account>, String> {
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
            let code = code
                .and_then(|index| row.cells.get(index))
                .map(|cell| cell.trim_matches(space))
                .unwrap_or_default();
            Ok(Account {
                code: code.into(),
                name: name.into(),
                amount: amount(row.cells.get(value).map(String::as_str), path, row.line)?,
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

fn report(rows: &[Row], first: &[&str], path: &Path) -> Result<Vec<Account>, String> {
    let (start, name) = rows.iter().enumerate().find_map(|(row, entry)| {
        entry.cells.iter().position(|cell| cell.trim_matches(space) == "Account").map(|column| (row, column))
    }).ok_or_else(|| format!(
        "expected columns 'Account' and 'Amount', or a Xero report header row containing 'Account', got {} in {}",
        quoted_list(first.iter().copied()), path.display(),
    ))?;
    let value = name + 1;
    let periods = rows[start].cells.get(value..).unwrap_or_default();
    if periods
        .first()
        .is_none_or(|cell| cell.trim_matches(space).is_empty())
    {
        return Err(format!(
            "no period column after 'Account' in {}",
            path.display()
        ));
    }
    if periods
        .iter()
        .any(|cell| !PERIOD.is_match(cell.trim_matches(space)))
    {
        return Err(format!(
            "unsupported report columns {} in {}; export a standard report with year, month or date headings. \
             For P&L tracking comparisons, set tracking_comparison=True after checking the source settings, \
             or reshape to Code,Account,Amount,Tracking Option.",
            quoted_list(periods.iter().map(|cell| cell.trim_matches(space))),
            path.display(),
        ));
    }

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
        if label.is_empty() || DERIVED.contains(&label.to_lowercase().as_str()) {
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
        if row
            .cells
            .iter()
            .skip(value)
            .all(|cell| cell.trim_matches(space).is_empty())
        {
            let folded = default_case_fold_str(label);
            let section = folded.strip_prefix("less ").unwrap_or(&folded);
            if SECTIONS.contains(&section)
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
        let (code, name) = split_code(label);
        accounts.push(Account {
            code: code.into(),
            name: name.into(),
            amount: sign * amount(Some(cell(value)), path, row.line)?,
        });
    }
    Ok(accounts)
}
