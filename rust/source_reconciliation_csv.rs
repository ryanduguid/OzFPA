use std::{borrow::Cow, collections::BTreeSet, fs, path::Path};

use bigdecimal::BigDecimal;
use indexmap::{IndexMap, map::Entry};

use crate::{
    inputs::space,
    xero_csv::{Row, file_error, quoted, quoted_list, records, with_amount},
};

use super::{AccountColumns, ledger_amount};

pub(super) struct AccountRow {
    pub(super) account: String,
    pub(super) month: Option<u32>,
    pub(super) amount: BigDecimal,
}

pub(super) fn month_label(month: u32) -> String {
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
            slot.insert(
                posting_amount(raw, |value, _, _| value)
                    .map_err(|e| format!("{e} in P&L CSV row {line}"))?,
            );
            Ok(())
        },
    )?;
    Ok(amounts)
}

fn posting_amount<T>(
    raw: Option<&str>,
    read: impl FnOnce(f64, &str, bool) -> T,
) -> Result<T, String> {
    let raw = raw.ok_or("missing amount field")?;
    with_amount(raw, read).ok_or_else(|| format!("invalid or non-finite amount {}", quoted(raw)))
}

pub(super) fn account_rows(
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
        records(path, &text, true),
        columns,
        period,
        "source",
        |account, month, raw, _| {
            result.push(AccountRow {
                account: account.into(),
                month,
                amount: posting_amount(raw, ledger_amount)??,
            });
            Ok(())
        },
    )?;
    Ok(result)
}

fn header_indices(
    headers: &[String],
    columns: AccountColumns<'_>,
    period: Option<&str>,
    kind: &str,
) -> Result<(usize, usize, Option<usize>), String> {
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
    Ok((
        indices[0],
        indices[indices.len() - 1],
        period.map(|_| indices[1]),
    ))
}

fn visit_row(
    row: &Row,
    header_len: usize,
    indices: (usize, usize, Option<usize>),
    kind: &str,
    visit: &mut impl FnMut(&str, Option<u32>, Option<&str>, usize) -> Result<(), String>,
) -> Result<(), String> {
    let (account_index, amount_index, period_index) = indices;
    if row.cells.len() > header_len {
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
        return Ok(());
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
    )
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
    let indices = header_indices(&headers, columns, period, kind)?;
    for row in rows {
        let row = row?;
        visit_row(&row, headers.len(), indices, kind, &mut visit)?;
    }
    Ok(())
}
