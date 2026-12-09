//! Derive a weekly forecast from a Xero balance sheet and optional aged CSVs.

use std::{
    collections::{BTreeSet, HashSet},
    fmt::Write as _,
    io::{self, Write as _},
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use bigdecimal::{BigDecimal, Context, RoundingMode, Zero};
use caseless::default_case_fold_str;
use chrono::{Datelike, NaiveDate};
use serde::Serialize;

use crate::{
    Config, Flow,
    gst::{Channel, Cycle, activity_statement_nominal},
    inputs::{horizon, space, window_week},
    python_text::decimal_digit,
    python_text::{float_text, printable},
    tax_dates::next_business_day,
    xero_csv::{self, quoted},
    xero_report::{self, XeroRow},
};

#[cfg(test)]
#[path = "cash13_exports_tests.rs"]
mod tests;

/// Input paths, account selectors and forecast window for an offline import.
pub struct Cash13ExportOptions<'a> {
    pub balance_sheet: &'a Path,
    /// Required for flat exports. If the file prints a day, any supplied date must agree.
    pub balance_sheet_date: Option<NaiveDate>,
    pub bank_accounts: &'a [&'a str],
    pub window_start: NaiveDate,
    pub receivables: Option<&'a Path>,
    pub payables: Option<&'a Path>,
    pub bas_accounts: &'a [&'a str],
    pub weeks: usize,
}

/// A derived weekly configuration and its reconciled assumptions.
#[derive(Debug)]
pub struct Cash13Export {
    config: Config,
    receipt: Cash13ExportReceipt,
}

/// The opening balance, imported flow totals and assumptions.
#[derive(Debug, Serialize)]
pub struct Cash13ExportReceipt {
    pub opening_cash: f64,
    pub window_start: NaiveDate,
    pub weeks: usize,
    pub receipts: Cash13ExportTotal,
    pub disbursements: Cash13ExportTotal,
    pub bas: Option<Cash13ExportBas>,
    pub assumptions: Vec<String>,
}

/// Count and total of the flows included in one side of the forecast.
#[derive(Debug, Serialize)]
pub struct Cash13ExportTotal {
    pub count: usize,
    pub total: f64,
}

/// Quarterly BAS payment or refund, with its forecast week when included.
#[derive(Debug, Serialize)]
pub struct Cash13ExportBas {
    pub quarter_end: NaiveDate,
    pub due_date: NaiveDate,
    pub amount: f64,
    pub week: Option<u64>,
}

impl Cash13Export {
    /// The weekly configuration accepted by the cash forecast.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The amounts and assumptions reported by the import.
    pub fn receipt(&self) -> &Cash13ExportReceipt {
        &self.receipt
    }

    /// Save the derived assumptions and config as a new YAML file.
    ///
    /// Returns the resolved path. Refuses an existing destination, including a
    /// symlink, and requires an existing parent and a UTF-8 receipt path.
    pub fn write_config(&self, path: impl AsRef<Path>) -> Result<PathBuf, String> {
        let path = path.as_ref();
        if !path.extension().is_some_and(|extension| {
            extension.eq_ignore_ascii_case("yaml") || extension.eq_ignore_ascii_case("yml")
        }) {
            return Err("the config must be written to a .yaml or .yml file".into());
        }
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        // Resolve the parent once. The final name must still be created exclusively.
        let destination = std::fs::canonicalize(parent)
            .map_err(|error| xero_csv::file_error(path, error))?
            .join(
                path.file_name()
                    .expect("a path with a YAML suffix names a file"),
            );
        if std::fs::symlink_metadata(&destination).is_ok() {
            return Err(xero_csv::file_error(
                path,
                io::ErrorKind::AlreadyExists.into(),
            ));
        }
        if destination.to_str().is_none() {
            return Err("the config receipt needs a UTF-8 output path".into());
        }
        save_new(&destination, self.yaml()?.as_bytes())
            .map_err(|error| xero_csv::file_error(path, error))?;
        Ok(destination)
    }

    pub(crate) fn yaml(&self) -> Result<String, String> {
        let mut text = String::from("# Derived from accounting exports. Assumptions:\n");
        for assumption in &self.receipt.assumptions {
            text.push_str("# - ");
            text.extend(
                assumption
                    .chars()
                    .map(|ch| if printable(ch) { ch } else { ' ' }),
            );
            text.push('\n');
        }
        text.push_str(&self.config_yaml()?);
        Ok(text)
    }

    fn config_yaml(&self) -> Result<String, String> {
        #[derive(Serialize)]
        struct Label<'a> {
            name: &'a str,
        }
        let mut yaml = format!("opening_cash: {}\n", yaml_float(self.config.opening_cash));
        if self.config.weeks != horizon() {
            writeln!(yaml, "weeks: {}", self.config.weeks).expect("writing to a string");
        }
        for (field, flows) in [
            ("receipts", &self.config.receipts),
            ("disbursements", &self.config.disbursements),
        ] {
            if flows.is_empty() {
                continue;
            }
            writeln!(yaml, "{field}:").expect("writing to a string");
            for flow in flows {
                if flow.name.is_ascii() {
                    let label = yaml_serde::to_string(&[Label { name: &flow.name }])
                        .map_err(|error| error.to_string())?;
                    yaml.push_str(&label);
                } else {
                    writeln!(yaml, "- name: {}", yaml_label(&flow.name))
                        .expect("writing to a string");
                }
                writeln!(
                    yaml,
                    "  amount: {}\n  start_week: {}",
                    yaml_float(flow.amount),
                    flow.start_week
                )
                .expect("writing to a string");
            }
        }
        writeln!(yaml, "window_start: '{}'", self.receipt.window_start)
            .expect("writing to a string");
        Ok(yaml)
    }
}

pub(crate) fn yaml_label(text: &str) -> String {
    let encoded = serde_json::to_string(text).expect("serialize a string");
    let mut yaml = String::with_capacity(encoded.len());
    for ch in encoded.chars() {
        match ch {
            '\u{85}' => yaml.push_str("\\N"),
            '\u{a0}' => yaml.push_str("\\_"),
            '\u{2028}' => yaml.push_str("\\L"),
            '\u{2029}' => yaml.push_str("\\P"),
            '\u{7f}' => yaml.push_str("\\x7F"),
            ch if ch.is_ascii() => yaml.push(ch),
            ch => match u32::from(ch) {
                code @ 0..=0xff => write!(yaml, "\\x{code:02X}"),
                code @ 0x100..=0xffff => write!(yaml, "\\u{code:04X}"),
                code => write!(yaml, "\\U{code:08X}"),
            }
            .expect("writing to a string"),
        }
    }
    yaml
}

// PyYAML's implicit float resolver needs a decimal point in exponent notation.
pub(crate) fn yaml_float(value: f64) -> String {
    let mut text = float_text(value);
    if let Some(exponent) = text.find('e')
        && !text[..exponent].contains('.')
    {
        text.insert_str(exponent, ".0");
    }
    text
}

fn save_new(path: &Path, text: &[u8]) -> io::Result<()> {
    let parent = path.parent().expect("resolved output has a parent");
    let mut directory = tempfile::Builder::new();
    directory.prefix(".fpa-export-");
    let mut file = tempfile::Builder::new();
    file.prefix("cash13-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        directory.permissions(std::fs::Permissions::from_mode(0o700));
        file.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let staging = directory.tempdir_in(parent)?;
    let mut staged = file.tempfile_in(staging.path())?;
    staged.write_all(text)?;
    staged
        .persist_noclobber(path)
        .map_err(|error| error.error)?;
    Ok(())
}

// The Python summary adds the shortest decimal spelling of each binary64 input.
static MONEY: LazyLock<Context> =
    LazyLock::new(|| Context::new(NonZeroU64::new(28).unwrap(), RoundingMode::HalfEven));

fn add_amount(total: &BigDecimal, amount: f64) -> BigDecimal {
    let decimal: BigDecimal = float_text(amount).parse().expect("finite decimal amount");
    MONEY.add_refs(total, &decimal)
}

fn amount(total: &BigDecimal, label: &str) -> Result<f64, String> {
    total
        .to_string()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("{label} must be finite"))
}

fn balance(rows: &[XeroRow], keys: &[&str], label: &str) -> Result<BigDecimal, String> {
    let mut total = BigDecimal::zero();
    let mut taken = BTreeSet::new();
    for key in keys {
        let hits: Vec<_> = rows
            .iter()
            .filter(|row| *key == row.code || *key == row.account)
            .collect();
        let identities: BTreeSet<_> = hits
            .iter()
            .map(|row| (row.code.as_str(), row.account.as_str()))
            .collect();
        let Some(identity) = identities.first() else {
            return Err(format!(
                "{label} {} is not an account code or name in the balance sheet export",
                quoted(key)
            ));
        };
        if identities.len() != 1 {
            let names: Vec<_> = identities
                .iter()
                .map(|(code, name)| format!("({}, {})", quoted(code), quoted(name)))
                .collect();
            return Err(format!(
                "{label} {} names {} accounts: [{}]",
                quoted(key),
                identities.len(),
                names.join(", ")
            ));
        }
        if !taken.insert(*identity) {
            return Err(format!(
                "{label} {} names an account already listed",
                quoted(key)
            ));
        }
        let subtotal = hits.iter().fold(BigDecimal::zero(), |total, row| {
            add_amount(&total, row.amount)
        });
        total = MONEY.add_refs(&total, &subtotal);
    }
    Ok(total)
}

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

fn aged_columns(name: &str, header: &[String]) -> Result<[usize; 4], String> {
    let headings: Vec<_> = header.iter().map(|cell| normalise_heading(cell)).collect();
    let mut columns = [0; 4];
    for (slot, (field, accepted)) in HEADINGS.iter().enumerate() {
        let found: Vec<_> = headings
            .iter()
            .enumerate()
            .filter(|(_, heading)| accepted.contains(&heading.as_str()))
            .collect();
        match found.as_slice() {
            [] => {
                return Err(format!(
                    "{name} has no {} column; accepted headings: {}",
                    quoted(field),
                    accepted.join(", ")
                ));
            }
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
    Ok(columns)
}

fn due_date(text: &str, location: &str) -> Result<NaiveDate, String> {
    parse_due_date(text).ok_or_else(|| {
        format!(
            "{location}: due date {} is not YYYY-MM-DD or DD/MM/YYYY",
            quoted(text)
        )
    })
}

fn parse_due_date(text: &str) -> Option<NaiveDate> {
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
    NaiveDate::from_ymd_opt(year, month.parse().ok()?, day)
}

fn aged_flows(
    path: Option<&Path>,
    start: NaiveDate,
    weeks: usize,
    kind: &str,
    verb: &str,
    read: &mut impl FnMut(&Path) -> io::Result<String>,
) -> Result<(Vec<Flow>, String), String> {
    let mut flows = Vec::new();
    let Some(path) = path else {
        return Ok((
            flows,
            format!("No aged {kind} export was given, so the config holds none."),
        ));
    };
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
    let columns = aged_columns(&name, header)?;
    let (mut overdue_count, mut later_count) = (0, 0);
    let (mut overdue, mut later) = (BigDecimal::zero(), BigDecimal::zero());
    let mut numbers = HashSet::new();
    for row in rows.iter().skip(1) {
        if row
            .cells
            .iter()
            .all(|cell| cell.trim_matches(space).is_empty())
        {
            continue;
        }
        let location = || format!("{name} line {}", row.line);
        if row.cells.len() != header.len() {
            return Err(format!(
                "{}: {} fields under {} headings",
                location(),
                row.cells.len(),
                header.len()
            ));
        }
        let cells = columns.map(|index| row.cells[index].trim_matches(space));
        if cells.contains(&"") {
            let missing = cells
                .iter()
                .zip(HEADINGS)
                .filter(|(cell, _)| cell.is_empty())
                .map(|(_, (field, _))| field)
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "{}: no {missing}; remove title and total rows",
                location()
            ));
        }
        let [contact, number, due_text, amount_text] = cells;
        let value = xero_csv::amount(amount_text).ok_or_else(|| {
            format!(
                "{}: amount due {} is not a number",
                location(),
                quoted(amount_text)
            )
        })?;
        if value <= 0.0 {
            return Err(format!(
                "{}: amount due {} is not above 0; apply credit notes to their invoices before exporting",
                location(),
                quoted(amount_text)
            ));
        }
        if !numbers.insert((contact, number)) {
            return Err(format!(
                "{}: {} from {} appears twice",
                location(),
                quoted(number),
                quoted(contact)
            ));
        }
        let due = due_date(due_text, &location())?;
        let Some(week) = window_week(due.max(start), start, weeks) else {
            later_count += 1;
            later = add_amount(&later, value);
            continue;
        };
        if due < start {
            overdue_count += 1;
            overdue = add_amount(&overdue, value);
        }
        flows.push(Flow::once(
            format!("{number} {contact} (due {due})"),
            value,
            week,
        ));
    }
    let two_places = |value: BigDecimal| {
        value
            .with_scale_round(2, RoundingMode::HalfEven)
            .to_plain_string()
    };
    let count = numbers.len();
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
    ))
}

fn bas(
    rows: &[XeroRow],
    keys: &[&str],
    quarter_end: NaiveDate,
    start: NaiveDate,
    weeks: usize,
) -> Result<(Cash13ExportBas, Option<Flow>, String), String> {
    if start.day() != 1 || !quarter_end.month().is_multiple_of(3) {
        return Err(format!(
            "BAS accounts need a balance sheet at a quarter end; {quarter_end} is not one, \
             so its BAS balance would mix 2 quarters"
        ));
    }
    let month = quarter_end.with_day(1).unwrap();
    let payable = -balance(rows, keys, "BAS account")?;
    let nominal = activity_statement_nominal(month, Cycle::Quarterly, Channel::Original, false)?;
    let due_date = next_business_day(nominal)?;
    let week = window_week(due_date, start, weeks);
    let names = keys.join(", ");
    let sentence = if payable.is_zero() {
        format!(
            "The balance of {names} is nil, so no BAS is paid or refunded for the quarter ending {quarter_end}."
        )
    } else {
        let settled = if payable > BigDecimal::zero() {
            "paid"
        } else {
            "refunded and banked"
        };
        let end = if week.is_some() {
            ".".into()
        } else {
            format!(", after week {weeks}, so it is left out.")
        };
        format!(
            "The balance of {names} is the quarterly BAS for the quarter ending {quarter_end}, \
                 {settled} on its original due date {due_date}, the earliest the rule allows{end}"
        )
    };
    let cash = amount(&payable, "BAS balance")?;
    let flow = week.filter(|_| !payable.is_zero()).map(|week| {
        Flow::once(
            format!("BAS quarter ending {quarter_end}"),
            cash.abs(),
            week,
        )
    });
    Ok((
        Cash13ExportBas {
            quarter_end,
            due_date,
            amount: cash,
            week,
        },
        flow,
        sentence,
    ))
}

fn total(flows: &[Flow], label: &str) -> Result<Cash13ExportTotal, String> {
    let value = flows.iter().fold(BigDecimal::zero(), |total, flow| {
        add_amount(&total, flow.amount)
    });
    Ok(Cash13ExportTotal {
        count: flows.len(),
        total: amount(&value, label)?,
    })
}

fn balance_date_origin(
    heading: &str,
    supplied: Option<NaiveDate>,
    required: NaiveDate,
    window_start: NaiveDate,
) -> Result<&'static str, String> {
    let (stated, origin) = if heading.is_empty() {
        let day = supplied.ok_or_else(|| format!(
            "the balance sheet export prints no date; give balance_sheet_date (--balance-sheet-date), \
             the day its balances are as at, which must be {required}, the day before window_start"
        ))?;
        (
            day,
            "supplied as balance_sheet_date; the export prints no date",
        )
    } else {
        let day = xero_report::printed_day(heading).ok_or_else(|| {
            let reason = if heading.split_whitespace().count() == 3 {
                "which is not a date".into()
            } else {
                format!("a period rather than a day; export it as at {required}")
            };
            format!(
                "the balance sheet export is headed {}, {reason}",
                quoted(heading)
            )
        })?;
        if let Some(date) = supplied
            && date != day
        {
            return Err(format!(
                "balance_sheet_date {date} conflicts with the balance sheet export, which is as at {day}"
            ));
        }
        (day, "the date the export prints")
    };
    if stated != required {
        return Err(format!(
            "the balance sheet is as at {stated}, but a window starting {window_start} needs balances as at {required}"
        ));
    }
    Ok(origin)
}

/// Derive a forecast from local balance sheet, receivables and payables exports.
///
/// Matches the selected accounts by code or name. Overdue items land in week 1.
/// Optional BAS accounts use the original quarterly date on the reviewed calendar.
pub fn cash13_config_from_exports(
    options: Cash13ExportOptions<'_>,
) -> Result<Cash13Export, String> {
    from_exports(options, |path| std::fs::read_to_string(path))
}

pub(crate) fn from_exports(
    options: Cash13ExportOptions<'_>,
    mut read: impl FnMut(&Path) -> io::Result<String>,
) -> Result<Cash13Export, String> {
    let Cash13ExportOptions {
        balance_sheet,
        balance_sheet_date,
        bank_accounts,
        window_start,
        receivables,
        payables,
        bas_accounts,
        weeks,
    } = options;
    if bank_accounts.is_empty() {
        return Err("name at least one bank account in the balance sheet export".into());
    }
    if !(1..=52).contains(&weeks) {
        return Err("weeks must be between 1 and 52".into());
    }
    let balance_date = window_start
        .pred_opt()
        .filter(|day| day.year() >= 1 && window_start.year() <= 9999)
        .ok_or("window_start must have a prior day in years 1 to 9999")?;
    let report = xero_report::read_report(balance_sheet, false, &mut read)?;
    let origin = balance_date_origin(
        &report.period,
        balance_sheet_date,
        balance_date,
        window_start,
    )?;
    let opening_cash = amount(
        &balance(&report.rows, bank_accounts, "bank account")?,
        "opening cash",
    )?;
    let bank_names = bank_accounts.join(", ");
    let (mut receipts, receipt_assumption) = aged_flows(
        receivables,
        window_start,
        weeks,
        "receivables",
        "received",
        &mut read,
    )?;
    let (mut disbursements, payment_assumption) =
        aged_flows(payables, window_start, weeks, "payables", "paid", &mut read)?;
    let (bas, bas_assumption) = if bas_accounts.is_empty() {
        (
            None,
            "No BAS accounts were named, so the config holds no GST or PAYG payment.".into(),
        )
    } else {
        let (bas, flow, sentence) = bas(
            &report.rows,
            bas_accounts,
            balance_date,
            window_start,
            weeks,
        )?;
        if let Some(flow) = flow {
            let flows = if bas.amount > 0.0 {
                &mut disbursements
            } else {
                &mut receipts
            };
            flows.push(flow);
        }
        (Some(bas), sentence)
    };
    let receipt = Cash13ExportReceipt {
        opening_cash,
        window_start,
        weeks,
        receipts: total(&receipts, "receipts total")?,
        disbursements: total(&disbursements, "disbursements total")?,
        bas,
        assumptions: vec![
            format!("Opening cash is the balance sheet total of {bank_names} as at {balance_date} ({origin}), the day before window_start."),
            format!("The forecast runs {weeks} weeks from {window_start}, with no facility limit and no \
                     headroom buffer; set facility_limit and headroom_buffer in the config if the business has them."),
            "Aged export due dates are read as YYYY-MM-DD or day first (DD/MM/YYYY).".into(),
            receipt_assumption,
            payment_assumption,
            bas_assumption,
            "Payroll, super guarantee and other recurring costs are not derived: these exports do not \
             date them, so add them to the config before relying on the forecast.".into(),
        ],
    };
    let config = Config {
        opening_cash,
        weeks,
        receipts,
        disbursements,
        facility_limit: None,
        headroom_buffer: 0.0,
        window_start: Some(window_start),
    };
    Ok(Cash13Export { config, receipt })
}
