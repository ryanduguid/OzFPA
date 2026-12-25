use std::{collections::HashSet, io, path::Path};

use bigdecimal::{BigDecimal, RoundingMode, Zero};
use caseless::default_case_fold_str;
use jiff::civil::Date;

use crate::{
    Flow,
    inputs::{space, window_week},
    python_text::decimal_digit,
    xero_csv::{self, Row, quoted},
    xero_report::XeroRow,
};

use super::{balance, decimal, two_places};

const HEADINGS: [(&str, &[&str]); 4] = [
    ("contact", &["contact", "customer", "supplier"]),
    (
        "number",
        &["invoice number", "invoice", "bill number", "bill"],
    ),
    ("due date", &["due date"]),
    (
        "amount due",
        &["amount due", "balance due", "due", "outstanding"],
    ),
];

fn normalise_heading(text: &str) -> String {
    let text = text.replace('_', " ");
    default_case_fold_str(
        &text
            .split(space)
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn aged_columns(
    name: &str,
    header: &[String],
    require_issued: bool,
) -> Result<([usize; 4], Option<usize>), String> {
    let headings: Vec<_> = header.iter().map(|cell| normalise_heading(cell)).collect();
    let mut columns = [0; 4];
    let mut issued = None;
    let optional = (
        "invoice date",
        &["invoice date", "issue date", "issued on"][..],
    );
    for (slot, (field, accepted)) in HEADINGS.into_iter().chain([optional]).enumerate() {
        let found: Vec<_> = headings
            .iter()
            .enumerate()
            .filter(|(_, heading)| accepted.contains(&heading.as_str()))
            .collect();
        match found.as_slice() {
            [] if slot == columns.len() && !require_issued => (),
            [] => {
                return Err(format!(
                    "{name} has no {} column; accepted headings: {}",
                    quoted(field),
                    accepted.join(", ")
                ));
            }
            [(index, _)] if slot == columns.len() => issued = Some(*index),
            [(index, _)] => columns[slot] = *index,
            _ => {
                return Err(format!(
                    "{name} has {} {} columns: {}; keep one",
                    found.len(),
                    quoted(field),
                    found
                        .iter()
                        .map(|(_, heading)| heading.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                ));
            }
        }
    }
    Ok((columns, issued))
}

fn due_date(text: &str, location: &str) -> Result<Date, String> {
    parse_due_date(text).ok_or_else(|| {
        format!(
            "{location}: due date {} is not YYYY-MM-DD or DD/MM/YYYY",
            quoted(text)
        )
    })
}

fn parse_due_date(text: &str) -> Option<Date> {
    let separator = if text.contains('/') { '/' } else { '-' };
    let (first, rest) = text.split_once(separator)?;
    let (month, last) = rest.split_once(separator)?;
    let (year, day) = if separator == '/' {
        (last, first)
    } else {
        (first, last)
    };
    if year.chars().count() != 4
        || !(1..=2).contains(&month.len())
        || !month.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let year = year.chars().try_fold(0, |number, ch| {
        Some(number * 10 + decimal_digit(ch).to_digit(10)? as i32)
    })?;
    if year == 0 {
        return None;
    }
    let mut digits = day.chars();
    let first = digits.next()?;
    let second = digits.next();
    if digits.next().is_some() {
        return None;
    }
    let day = match (first, second) {
        (digit @ '1'..='9', None) | (' ', Some(digit @ '1'..='9')) => digit.to_digit(10)?,
        (first @ ('0' | '3'), Some(last)) => first.to_digit(10)? * 10 + last.to_digit(10)?,
        (first @ '1'..='2', Some(last)) => {
            first.to_digit(10)? * 10 + decimal_digit(last).to_digit(10)?
        }
        _ => return None,
    };
    Date::new(
        i16::try_from(year).ok()?,
        month.parse().ok()?,
        i8::try_from(day).ok()?,
    )
    .ok()
}

fn parse_aged_cells<'a>(
    row: &'a Row,
    header_len: usize,
    columns: [usize; 4],
    issued_column: Option<usize>,
    require_issued: bool,
    location: &str,
) -> Result<([&'a str; 4], Option<&'a str>), String> {
    if row.cells.len() != header_len {
        return Err(format!(
            "{location}: {} fields under {header_len} headings",
            row.cells.len()
        ));
    }
    let cells = columns.map(|index| row.cells[index].trim_matches(space));
    let issued = issued_column
        .map(|i| row.cells[i].trim_matches(space))
        .filter(|v| !v.is_empty());
    let missing_issued = require_issued && issued.is_none();
    if cells.contains(&"") || missing_issued {
        let missing = cells
            .iter()
            .zip(HEADINGS)
            .filter(|(cell, _)| cell.is_empty())
            .map(|(_, (field, _))| field)
            .chain(missing_issued.then_some("invoice date"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "{location}: no {missing}; remove title and total rows"
        ));
    }
    Ok((cells, issued))
}

fn parse_aged_dates(
    due_text: &str,
    issued_text: Option<&str>,
    location: &str,
) -> Result<(Date, Option<Date>), String> {
    let due = due_date(due_text, location)?;
    let issued = issued_text
        .map(|text| {
            parse_due_date(text).ok_or_else(|| {
                format!(
                    "{location}: invoice date {} is not YYYY-MM-DD or DD/MM/YYYY",
                    quoted(text)
                )
            })
        })
        .transpose()?;
    if let Some(date) = issued
        && due < date
    {
        return Err(format!(
            "{location}: due date {due} precedes invoice date {date}"
        ));
    }
    Ok((due, issued))
}

fn parse_aged_amount(amount_text: &str, location: &str) -> Result<f64, String> {
    let value = xero_csv::amount(amount_text).ok_or_else(|| {
        format!(
            "{location}: amount due {} is not a number",
            quoted(amount_text)
        )
    })?;
    if value <= 0.0 {
        return Err(format!(
            "{location}: amount due {} is not above 0; apply credit notes to their invoices before exporting",
            quoted(amount_text)
        ));
    }
    Ok(value)
}

pub(super) fn read_aged(
    path: &Path,
    require_issued: bool,
    read: &mut impl FnMut(&Path) -> io::Result<String>,
    mut add: impl FnMut(&str, &str, Date, Option<Date>, f64),
) -> Result<usize, String> {
    let text = read(path).map_err(|error| xero_csv::file_error(path, error))?;
    let rows = xero_csv::parse(path, &text, true)?;
    let header = rows
        .first()
        .map(|row| row.cells.as_slice())
        .unwrap_or_default();
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    let (columns, issued_column) = aged_columns(&name, header, require_issued)?;
    let mut numbers = HashSet::new();
    for row in rows.iter().skip(1) {
        if row
            .cells
            .iter()
            .all(|cell| cell.trim_matches(space).is_empty())
        {
            continue;
        }
        let location = format!("{name} line {}", row.line);
        let ([contact, number, due_text, amount_text], issued_text) = parse_aged_cells(
            row,
            header.len(),
            columns,
            issued_column,
            require_issued,
            &location,
        )?;
        let value = parse_aged_amount(amount_text, &location)?;
        if !numbers.insert((contact, number)) {
            return Err(format!(
                "{location}: {} from {} appears twice",
                quoted(number),
                quoted(contact)
            ));
        }
        let (due, issued) = parse_aged_dates(due_text, issued_text, &location)?;
        add(contact, number, due, issued, value);
    }
    Ok(numbers.len())
}

pub(super) fn aged_flows(
    path: Option<&Path>,
    start: Date,
    weeks: usize,
    kind: &str,
    verb: &str,
    read: &mut impl FnMut(&Path) -> io::Result<String>,
) -> Result<(Vec<Flow>, String, Option<BigDecimal>), String> {
    let mut flows = Vec::new();
    let Some(path) = path else {
        return Ok((
            flows,
            format!("No aged {kind} export was given, so the config holds none."),
            None,
        ));
    };
    let (mut overdue_count, mut later_count) = (0, 0);
    let (mut overdue, mut later, mut listed) =
        (BigDecimal::zero(), BigDecimal::zero(), BigDecimal::zero());
    let count = read_aged(path, false, read, |contact, number, due, _, value| {
        listed += decimal(value);
        let Some(week) = window_week(due.max(start), start, weeks) else {
            later_count += 1;
            later += decimal(value);
            return;
        };
        if due < start {
            overdue_count += 1;
            overdue += decimal(value);
        }
        flows.push(Flow::once(
            format!("{number} {contact} (due {due})"),
            value,
            week,
        ));
    })?;
    let in_week = flows.len() - overdue_count;
    let overdue = two_places(overdue);
    let later = two_places(later);
    Ok((
        flows,
        format!(
            "Of the {count} {kind}: {in_week} {verb} in full in the week due, \
         {overdue_count} overdue ({overdue}) {verb} in week 1 and \
         {later_count} due after week {weeks} ({later}) left out."
        ),
        Some(listed),
    ))
}

pub(super) enum LedgerComparison {
    Recorded(String),
    Differs(String),
}

/// What comparing an aged listing with its control accounts found.
pub(super) fn compare_with_ledger(
    rows: &[XeroRow],
    accounts: &[String],
    listed: Option<BigDecimal>,
    kind: &str,
    balance_date: Date,
) -> Result<Option<LedgerComparison>, String> {
    let Some(listed) = listed else {
        return Ok(None);
    };
    if accounts.is_empty() {
        return Ok(Some(LedgerComparison::Recorded(format!(
            "The aged {kind} were not compared with the ledger, because no {kind} control account was named."
        ))));
    }
    let keys: Vec<_> = accounts.iter().map(String::as_str).collect();
    let (mut ledger, _) = balance(rows, &keys, &format!("{kind} account"))?;
    if kind == "payables" {
        ledger = -ledger;
    }
    let listed = listed.with_scale_round(2, RoundingMode::HalfEven);
    let ledger = ledger.with_scale_round(2, RoundingMode::HalfEven);
    let gap = &listed - &ledger;
    let named = format!("the balance of {} as at {balance_date}", keys.join(", "));
    if gap.is_zero() {
        return Ok(Some(LedgerComparison::Recorded(format!(
            "The aged {kind} total {}, which agrees with {named}.",
            listed.to_plain_string()
        ))));
    }
    let direction = if gap > BigDecimal::zero() {
        "higher"
    } else {
        "lower"
    };
    Ok(Some(LedgerComparison::Differs(format!(
        "The aged {kind} total {}, but {named} is {}. The listing is {} {direction}: \
         find the difference before relying on the forecast.",
        listed.to_plain_string(),
        ledger.to_plain_string(),
        gap.abs().to_plain_string()
    ))))
}
