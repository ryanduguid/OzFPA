use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

use caseless::default_case_fold_str;
use chrono::NaiveDate;
use regex::Regex;

use crate::inputs::space;
use crate::python_text::decimal_digit;
use crate::source_reconciliation::ledger_amount;
use crate::xero_csv::{self, Row, quoted, quoted_list};

use super::{XeroReport, XeroRow};

pub(super) fn column(fields: &[&str], name: &str) -> Option<usize> {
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

fn flat_row(
    row: &Row,
    width: usize,
    columns: (usize, usize, Option<usize>, Option<usize>),
    path: &Path,
) -> Result<XeroRow, String> {
    let (name_col, value_col, code, tracking) = columns;
    if row
        .cells
        .iter()
        .skip(width)
        .any(|cell| !cell.trim_matches(space).is_empty())
    {
        return Err(format!(
            "extra fields in Xero CSV row {}; quote any amount that contains a comma",
            row.line
        ));
    }
    let name = row
        .cells
        .get(name_col)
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
        amount: amount(row.cells.get(value_col).map(String::as_str), path, row.line)?,
        tracking_option: optional(tracking).into(),
    })
}

pub(super) fn flat(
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
    let cols = (
        name,
        value,
        column(fields, "Code"),
        column(fields, "Tracking Option"),
    );
    rows.iter()
        .map(|row| flat_row(row, fields.len(), cols, path))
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

fn report_options<'a>(
    rows: &[Row],
    start: usize,
    name: usize,
    first: &[&str],
    columns: &[&'a str],
    path: &Path,
    tracking: bool,
) -> Result<Vec<&'a str>, String> {
    if tracking {
        if name != 0
            || default_case_fold_str(first.first().copied().unwrap_or_default())
                != "profit and loss"
        {
            return Err("tracking_comparison requires the standard P&L report layout".into());
        }
        let mut seen = HashSet::new();
        let mut options = Vec::with_capacity(columns.len());
        for option in columns {
            let folded = default_case_fold_str(option);
            let unassigned = folded == "unassigned";
            if matches!(folded.as_str(), "" | "total" | "(untracked)") || !seen.insert(folded) {
                return Err(format!(
                    "ambiguous tracking columns {} in {}",
                    quoted_list(columns.iter().copied()),
                    path.display()
                ));
            }
            options.push(if unassigned { "" } else { *option });
        }
        Ok(options)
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
        Ok(vec![""])
    }
}

struct ReportLayout<'a> {
    name: usize,
    value: usize,
    width: usize,
    tracking: bool,
    has_total: bool,
    options: &'a [&'a str],
    path: &'a Path,
}

fn handle_blank_row(
    row: &Row,
    label: &str,
    layout: &ReportLayout<'_>,
    headings: &mut HashSet<String>,
    sign: &mut f64,
) -> Result<(), String> {
    let folded = default_case_fold_str(label);
    let section = folded.strip_prefix("less ").unwrap_or(&folded);
    let section_row = SECTIONS.contains(&section);
    if layout.tracking && !section_row {
        if row.cells.len() != layout.width {
            return Err(format!(
                "tracking row {} has the wrong number of columns in {}",
                quoted(label),
                layout.path.display()
            ));
        }
        return Err(format!(
            "tracking row {} has no amounts in {}",
            quoted(label),
            layout.path.display()
        ));
    }
    if section_row
        && row
            .cells
            .iter()
            .take(layout.value)
            .filter(|cell| !cell.trim_matches(space).is_empty())
            .count()
            == 1
    {
        *sign = if ["expense", "cost", "liabilit", "equity"]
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
    Ok(())
}

fn cell_text(row: &Row, index: usize) -> &str {
    row.cells
        .get(index)
        .map(String::as_str)
        .unwrap_or_default()
        .trim_matches(space)
}

fn check_tracking_total(row: &Row, width: usize) -> Result<(), String> {
    if row.cells.len() != width
        || row.cells[1..].iter().any(|cell| {
            cell.trim_matches(space)
                .trim_matches(['$', ',', ' '])
                .is_empty()
        })
    {
        return Err(format!(
            "incomplete tracking amounts in Xero report row {}",
            row.line
        ));
    }
    let amount = |cell: &str| {
        xero_csv::with_amount(cell, ledger_amount)
            .and_then(Result::ok)
            .ok_or_else(|| format!("invalid tracking amount in Xero report row {}", row.line))
    };
    let mut total = bigdecimal::BigDecimal::default();
    for cell in &row.cells[1..width - 1] {
        total += amount(cell)?;
    }
    if total != amount(&row.cells[width - 1])? {
        return Err(format!(
            "tracking total mismatch in Xero report row {}",
            row.line
        ));
    }
    Ok(())
}

fn skip_or_reject_row(
    row: &Row,
    label: &str,
    blank: bool,
    layout: &ReportLayout<'_>,
    headings: &HashSet<String>,
) -> Result<bool, String> {
    let derived = DERIVED.contains(&label.to_lowercase().as_str());
    if layout.has_total && (!blank || derived || label.starts_with("Total ")) {
        check_tracking_total(row, layout.width)?;
    }
    if !layout.tracking
        && row
            .cells
            .iter()
            .skip(layout.width)
            .any(|cell| !cell.trim_matches(space).is_empty())
    {
        return Err(format!(
            "extra fields in Xero report row {}; quote any amount that contains a comma",
            row.line,
        ));
    }
    if derived {
        return Ok(true);
    }
    if let Some(total) = label.strip_prefix("Total ") {
        if !headings.contains(&default_case_fold_str(total)) {
            return Err(format!(
                "row {} reads as a subtotal, but no {} heading precedes it in {}; if it is a posting account, rename it",
                quoted(label),
                quoted(total),
                layout.path.display(),
            ));
        }
        return Ok(true);
    }
    // An unlabelled comparison-only row contributes nothing to the first period.
    if !layout.tracking && label.is_empty() && cell_text(row, layout.value).is_empty() {
        return Ok(true);
    }
    if cell_text(row, layout.name).is_empty() && !blank {
        return Err(format!(
            "missing account in Xero report row {} in {}",
            row.line,
            layout.path.display()
        ));
    }
    Ok(label.is_empty())
}

fn process_report_row(
    row: &Row,
    layout: &ReportLayout<'_>,
    headings: &mut HashSet<String>,
    sign: &mut f64,
    accounts: &mut Vec<XeroRow>,
) -> Result<(), String> {
    let cell = |index| {
        row.cells
            .get(index)
            .map(String::as_str)
            .unwrap_or_default()
            .trim_matches(space)
    };
    let label = match cell(layout.name) {
        "" if layout.name != 0 => cell(0),
        label => label,
    };
    let blank = row
        .cells
        .iter()
        .skip(layout.value)
        .all(|cell| cell.trim_matches(space).is_empty());
    if skip_or_reject_row(row, label, blank, layout, headings)? {
        return Ok(());
    }
    if blank {
        return handle_blank_row(row, label, layout, headings, sign);
    }
    if layout.tracking && row.cells.len() != layout.width {
        return Err(format!(
            "tracking row {} has the wrong number of columns in {}",
            quoted(label),
            layout.path.display()
        ));
    }
    let (code, account) = split_code(label);
    for (index, option) in layout.options.iter().enumerate() {
        accounts.push(XeroRow {
            code: code.into(),
            account: account.into(),
            amount: *sign * amount(Some(cell(layout.value + index)), layout.path, row.line)?,
            tracking_option: (*option).into(),
        });
    }
    Ok(())
}

fn find_report_header(rows: &[Row], first: &[&str], path: &Path) -> Result<(usize, usize), String> {
    rows.iter()
        .enumerate()
        .find_map(|(row, entry)| {
            entry
                .cells
                .iter()
                .position(|cell| cell.trim_matches(space) == "Account")
                .map(|column| (row, column))
        })
        .ok_or_else(|| {
            format!(
                "expected columns 'Account' and 'Amount', or a Xero report header row containing 'Account', got {} in {}",
                quoted_list(first.iter().copied()),
                path.display(),
            )
        })
}

pub(super) fn report(
    rows: &[Row],
    first: &[&str],
    path: &Path,
    tracking: bool,
) -> Result<XeroReport, String> {
    let (start, name) = find_report_header(rows, first, path)?;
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
    let has_total = tracking && columns.ends_with(&["Unassigned", "Total"]);
    let headings = if has_total {
        &columns[..columns.len() - 1]
    } else {
        &columns
    };
    let options = report_options(rows, start, name, first, headings, path, tracking)?;
    let layout = ReportLayout {
        name,
        value,
        width,
        tracking,
        has_total,
        options: &options,
        path,
    };
    let mut headings = HashSet::new();
    let mut sign = 1.0;
    let mut accounts = Vec::new();
    for row in &rows[start + 1..] {
        process_report_row(row, &layout, &mut headings, &mut sign, &mut accounts)?;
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
