//! Derive a weekly forecast from a Xero balance sheet and optional aged CSVs.

use std::{
    collections::{BTreeSet, HashSet},
    fmt::Write as _,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

use bigdecimal::{BigDecimal, RoundingMode, Zero};
use caseless::default_case_fold_str;
use chrono::{Datelike, NaiveDate};
use serde::Serialize;

use crate::{
    Config, Flow, PaygDueRule, PaygWithholder,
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

#[path = "cash13_history.rs"]
mod history;
#[path = "cash13_schedules.rs"]
mod schedules;

pub use history::ReceivablesPrediction;
pub use schedules::{BreachRisk, LoanSummary, PayrollSummary};

/// Optional schedule lists (YAML) and completed invoice history (CSV).
#[derive(Default)]
pub struct Cash13ExportFiles {
    pub payroll: Option<PathBuf>,
    pub loans: Option<PathBuf>,
    pub paid_invoices: Option<PathBuf>,
    pub paid_receipts: Option<PathBuf>,
}

#[derive(Default)]
pub(crate) struct Supplements<'a> {
    pub payroll: Option<Vec<schedules::Payroll>>,
    pub loans: Option<Vec<schedules::Loan>>,
    pub paid_invoices: Option<&'a Path>,
    pub paid_receipts: Option<&'a Path>,
}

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

/// Tax dates and separate PAYG withholding balances for a weekly export.
#[derive(Default)]
pub struct Cash13TaxOptions {
    pub bas_cycle: Cycle,
    pub lodgment_channel: Channel,
    pub december_agent_date: bool,
    pub paygw_accounts: Vec<String>,
    pub paygw_withholder: Option<PaygWithholder>,
    pub deferred_bas_payer: bool,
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

/// Quarterly BAS payment or refund, with its forecast week when included.
#[derive(Debug, Serialize)]
pub struct Cash13ExportBas {
    pub quarter_end: NaiveDate,
    pub due_date: NaiveDate,
    pub amount: f64,
    pub week: Option<u64>,
}

/// The extended export retains the quarterly interface for existing callers.
#[derive(Debug)]
pub struct Cash13TaxExport {
    weekly: Cash13Export,
    bas: Option<Cash13ExportTax>,
    paygw: Option<Cash13ExportTax>,
    payroll: Option<PayrollSummary>,
    loans: Option<LoanSummary>,
    receivables_prediction: Option<ReceivablesPrediction>,
}

/// Summary of the forecast including the selected opening tax periods.
#[derive(Debug, Serialize)]
pub struct Cash13TaxReceipt<'a> {
    pub opening_cash: f64,
    pub window_start: NaiveDate,
    pub weeks: usize,
    pub receipts: &'a Cash13ExportTotal,
    pub disbursements: &'a Cash13ExportTotal,
    pub bas: Option<&'a Cash13ExportTax>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paygw: Option<&'a Cash13ExportTax>,
    pub assumptions: &'a [String],
}

/// Complete receipt for imports with recurring payments or paid history.
#[derive(Debug, Serialize)]
pub struct Cash13FileReceipt<'a> {
    #[serde(flatten)]
    pub base: Cash13TaxReceipt<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payroll: Option<&'a PayrollSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loans: Option<&'a LoanSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receivables_prediction: Option<&'a ReceivablesPrediction>,
}

impl Cash13TaxExport {
    pub fn config(&self) -> &Config {
        self.weekly.config()
    }

    pub fn receipt(&self) -> Cash13TaxReceipt<'_> {
        let r = self.weekly.receipt();
        Cash13TaxReceipt {
            opening_cash: r.opening_cash,
            window_start: r.window_start,
            weeks: r.weeks,
            receipts: &r.receipts,
            disbursements: &r.disbursements,
            bas: self.bas.as_ref(),
            paygw: self.paygw.as_ref(),
            assumptions: &r.assumptions,
        }
    }

    /// Include schedule and prediction summaries when the corresponding inputs were supplied.
    pub fn full_receipt(&self) -> Cash13FileReceipt<'_> {
        Cash13FileReceipt {
            base: self.receipt(),
            payroll: self.payroll.as_ref(),
            loans: self.loans.as_ref(),
            receivables_prediction: self.receivables_prediction.as_ref(),
        }
    }

    pub fn write_config(&self, path: impl AsRef<Path>) -> Result<PathBuf, String> {
        self.weekly.write_config(path)
    }

    pub(crate) fn yaml(&self) -> Result<String, String> {
        self.weekly.yaml()
    }
}

/// Count and total of the flows included in one side of the forecast.
#[derive(Debug, Serialize)]
pub struct Cash13ExportTotal {
    pub count: usize,
    pub total: f64,
}

/// Each tax receipt identifies exactly one kind of opening period.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Cash13TaxPeriod {
    QuarterEnd(NaiveDate),
    PeriodEnd(NaiveDate),
    AsAt(NaiveDate),
}

/// Opening BAS or PAYG withholding payment or refund, with its forecast week when included.
#[derive(Debug, Serialize)]
pub struct Cash13ExportTax {
    #[serde(flatten)]
    pub period: Cash13TaxPeriod,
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
                    append_label(&mut yaml, &label);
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

// PyYAML folds a single space after column 80. Leave escapes and multiline scalars alone.
fn append_label(out: &mut String, line: &str) {
    if line.len() <= 82 || line.starts_with("- name: \"") || line.trim_end().contains('\n') {
        out.push_str(line);
        return;
    }
    let mut start = 0;
    let mut indent = 0;
    for (i, window) in line.as_bytes().windows(3).enumerate() {
        let space = i + 1;
        if window[1] == b' '
            && window[0] != b' '
            && window[2] != b' '
            && space + indent > start + 80
        {
            out.push_str(&line[start..space]);
            out.push_str("\n    ");
            start = space + 1;
            indent = 4;
        }
    }
    out.push_str(&line[start..]);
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
        file.permissions(std::fs::Permissions::from_mode(0o600));
    }
    let staging = directory.tempdir_in(parent)?;
    let mut staged = file.tempfile_in(staging.path())?;
    staged.write_all(text)?;
    staged
        .persist_noclobber(path)
        .map_err(|error| error.error)?;
    Ok(())
}

// Keep each shortest decimal spelling exact until opposite balances have cancelled.
fn decimal(value: f64) -> BigDecimal {
    float_text(value).parse().expect("finite decimal amount")
}

fn two_places(value: BigDecimal) -> String {
    value
        .with_scale_round(2, RoundingMode::HalfEven)
        .to_plain_string()
}

fn amount(total: &BigDecimal, label: &str) -> Result<f64, String> {
    total
        .to_string()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("{label} must be finite"))
}

type Accounts<'a> = BTreeSet<(&'a str, &'a str)>;

fn require_disjoint(left: &Accounts<'_>, right: &Accounts<'_>, names: &str) -> Result<(), String> {
    let overlap: Vec<_> = left
        .intersection(right)
        .map(|(code, name)| format!("({}, {})", quoted(code), quoted(name)))
        .collect();
    if !overlap.is_empty() {
        return Err(format!(
            "accounts cannot appear in both {names}: [{}]",
            overlap.join(", ")
        ));
    }
    Ok(())
}

fn balance<'a>(
    rows: &'a [XeroRow],
    keys: &[&str],
    label: &str,
) -> Result<(BigDecimal, Accounts<'a>), String> {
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
        for row in hits {
            total += decimal(row.amount);
        }
    }
    Ok((total, taken))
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

fn read_aged(
    path: &Path,
    require_issued: bool,
    read: &mut impl FnMut(&Path) -> io::Result<String>,
    mut add: impl FnMut(&str, &str, NaiveDate, Option<NaiveDate>, f64),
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
        let issued = issued
            .map(|text| {
                parse_due_date(text).ok_or_else(|| {
                    format!(
                        "{}: invoice date {} is not YYYY-MM-DD or DD/MM/YYYY",
                        location(),
                        quoted(text)
                    )
                })
            })
            .transpose()?;
        if let Some(date) = issued
            && due < date
        {
            return Err(format!(
                "{}: due date {due} precedes invoice date {date}",
                location()
            ));
        }
        add(contact, number, due, issued, value);
    }
    Ok(numbers.len())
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
    let (mut overdue_count, mut later_count) = (0, 0);
    let (mut overdue, mut later) = (BigDecimal::zero(), BigDecimal::zero());
    let count = read_aged(path, false, read, |contact, number, due, _, value| {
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
    ))
}

impl Cash13ExportTax {
    fn add_flow(&self, receipts: &mut Vec<Flow>, disbursements: &mut Vec<Flow>) {
        let Some(week) = self.week else { return };
        if self.amount == 0.0 {
            return;
        }
        let label = match self.period {
            Cash13TaxPeriod::QuarterEnd(day) => format!("BAS quarter ending {day}"),
            Cash13TaxPeriod::PeriodEnd(day) => format!("BAS month ending {day}"),
            Cash13TaxPeriod::AsAt(day) => format!(
                "Opening PAYG withholding as at {day} (due {})",
                self.due_date
            ),
        };
        let flows = if self.amount > 0.0 {
            disbursements
        } else {
            receipts
        };
        flows.push(Flow::once(label, self.amount.abs(), week));
    }

    fn settlement(&self, weeks: usize) -> (&'static str, String) {
        let action = if self.amount > 0.0 {
            "paid"
        } else {
            "refunded and banked"
        };
        let end = if self.week.is_some() {
            ".".into()
        } else {
            format!(", after week {weeks}, so it is left out.")
        };
        (action, end)
    }
}

impl Cash13TaxOptions {
    fn withholding_rule(&self, missing: &str) -> Result<PaygDueRule, String> {
        Ok(PaygDueRule {
            withholder: self.paygw_withholder.ok_or(missing)?,
            deferred_bas_payer: self.deferred_bas_payer,
            channel: self.lodgment_channel,
            december_agent_date: self.december_agent_date,
        })
    }

    fn bas(
        &self,
        keys: &[&str],
        amount: f64,
        day: NaiveDate,
        start: NaiveDate,
        weeks: usize,
    ) -> Result<(Cash13ExportTax, String), String> {
        let monthly = self.bas_cycle == Cycle::Monthly;
        let (period, unit, prefix) = if monthly {
            (Cash13TaxPeriod::PeriodEnd(day), "month", "monthly ")
        } else {
            (Cash13TaxPeriod::QuarterEnd(day), "quarter", "")
        };
        if start.day() != 1 || (!monthly && !day.month().is_multiple_of(3)) {
            return Err(format!(
                "{prefix}BAS accounts need a balance sheet at a {unit} end; {day} is not one, so its BAS balance would mix 2 {unit}s"
            ));
        }
        let nominal = activity_statement_nominal(
            day.with_day(1).unwrap(),
            self.bas_cycle,
            self.lodgment_channel,
            self.december_agent_date,
        )?;
        let due_date = next_business_day(nominal)?;
        let tax = Cash13ExportTax {
            period,
            due_date,
            amount,
            week: window_week(due_date, start, weeks),
        };
        let names = keys.join(", ");
        let sentence = if amount == 0.0 {
            format!(
                "The balance of {names} is nil, so no {prefix}BAS is paid or refunded for the {unit} ending {day}."
            )
        } else {
            let (settled, end) = tax.settlement(weeks);
            let when = match (self.bas_cycle, self.lodgment_channel) {
                (Cycle::Monthly, _) if self.december_agent_date && day.month() == 12 => {
                    format!("December agent due date {due_date}")
                }
                (Cycle::Monthly, _) => format!("monthly due date {due_date}"),
                (_, Channel::Original) => {
                    format!("original due date {due_date}, the earliest the rule allows")
                }
                (_, Channel::Online) => format!("online lodgment due date {due_date}"),
                (_, Channel::Agent) => format!("agent lodgment due date {due_date}"),
            };
            format!(
                "The balance of {names} is the {unit}ly BAS for the {unit} ending {day}, {settled} on its {when}{end}"
            )
        };
        Ok((tax, sentence))
    }

    fn paygw(
        &self,
        rows: &[XeroRow],
        banks: &Accounts<'_>,
        bas: &Accounts<'_>,
        day: NaiveDate,
        start: NaiveDate,
        weeks: usize,
    ) -> Result<(Cash13ExportTax, String), String> {
        let rule = self
            .withholding_rule("paygw_accounts requires paygw_withholder ('small' or 'medium')")?;
        let withholder = rule.withholder;
        let keys: Vec<_> = self.paygw_accounts.iter().map(String::as_str).collect();
        let (raw, accounts) = balance(rows, &keys, "PAYGW account")?;
        require_disjoint(bas, &accounts, "bas_accounts and paygw_accounts")?;
        require_disjoint(banks, &accounts, "bank_accounts and paygw_accounts")?;
        let due_date = rule.due_date(day)?;
        let amount = amount(&-raw, "PAYGW balance")?;
        let tax = Cash13ExportTax {
            period: Cash13TaxPeriod::AsAt(day),
            due_date,
            amount,
            week: window_week(due_date, start, weeks),
        };
        let names = keys.join(", ");
        let sentence = if amount == 0.0 {
            format!(
                "The balance of {names} is nil, so no opening PAYG withholding is paid or refunded as at {day}."
            )
        } else {
            let (settled, end) = tax.settlement(weeks);
            let category = if withholder == PaygWithholder::Small {
                "small"
            } else {
                "medium"
            };
            format!(
                "The balance of {names} is opening PAYG withholding as at {day}, {settled} on {due_date} ({category} withholder){end} Assumes the opening balance represents the current withholding period with no prior-period arrears."
            )
        };
        Ok((tax, sentence))
    }
}

fn total(flows: &[Flow], label: &str) -> Result<Cash13ExportTotal, String> {
    let value = flows
        .iter()
        .map(|flow| decimal(flow.amount))
        .sum::<BigDecimal>();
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
    Ok(cash13_config_from_exports_with_tax(options, &Cash13TaxOptions::default())?.weekly)
}

/// Set the BAS cycle and lodgment channel and optionally settle separate withholding accounts.
pub fn cash13_config_from_exports_with_tax(
    options: Cash13ExportOptions<'_>,
    tax: &Cash13TaxOptions,
) -> Result<Cash13TaxExport, String> {
    cash13_config_from_export_files(options, tax, &Cash13ExportFiles::default())
}

fn schedule_file<T: serde::de::DeserializeOwned>(
    path: &Path,
    label: &str,
) -> Result<Vec<T>, String> {
    let text = std::fs::read_to_string(path).map_err(|error| xero_csv::file_error(path, error))?;
    let value: yaml_serde::Value = yaml_serde::from_str(&text).map_err(|e| e.to_string())?;
    if !value
        .as_sequence()
        .is_some_and(|items| items.iter().all(yaml_serde::Value::is_mapping))
    {
        return Err(format!(
            "{label} file must contain a YAML list of schedules"
        ));
    }
    crate::inputs::untagged(value).map_err(|e| format!("{label}: {e}"))
}

/// Include payroll, loan and paid-history inputs alongside the opening balance and aged items.
pub fn cash13_config_from_export_files(
    options: Cash13ExportOptions<'_>,
    tax: &Cash13TaxOptions,
    files: &Cash13ExportFiles,
) -> Result<Cash13TaxExport, String> {
    let supplements = Supplements {
        payroll: files
            .payroll
            .as_deref()
            .map(|p| schedule_file(p, "payroll"))
            .transpose()?,
        loans: files
            .loans
            .as_deref()
            .map(|p| schedule_file(p, "loans"))
            .transpose()?,
        paid_invoices: files.paid_invoices.as_deref(),
        paid_receipts: files.paid_receipts.as_deref(),
    };
    from_exports(options, tax, supplements, |path| {
        std::fs::read_to_string(path)
    })
}

pub(crate) fn from_exports(
    options: Cash13ExportOptions<'_>,
    tax: &Cash13TaxOptions,
    extra: Supplements<'_>,
    mut read: impl FnMut(&Path) -> io::Result<String>,
) -> Result<Cash13TaxExport, String> {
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
    tax.bas_cycle
        .check_lodgment(tax.lodgment_channel, tax.december_agent_date)?;
    if tax.bas_cycle == Cycle::Monthly && tax.deferred_bas_payer {
        return Err("deferred_bas_payer cannot be True with a monthly BAS cycle".into());
    }
    if tax.paygw_withholder == Some(PaygWithholder::Large) {
        return Err("large withholders need explicit due dates".into());
    }
    let history = match (extra.paid_invoices, extra.paid_receipts) {
        (None, None) => None,
        (Some(paid), Some(received)) => Some((
            receivables.ok_or("paid_invoices and paid_receipts require a receivables export")?,
            paid,
            received,
        )),
        _ => return Err("paid_invoices and paid_receipts must be supplied together".into()),
    };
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
    let (cash, banks) = balance(&report.rows, bank_accounts, "bank account")?;
    let opening_cash = amount(&cash, "opening cash")?;
    let bank_names = bank_accounts.join(", ");
    let mut assumptions = vec![
        format!(
            "Opening cash is the balance sheet total of {bank_names} as at {balance_date} ({origin}), the day before window_start."
        ),
        format!(
            "The forecast runs {weeks} weeks from {window_start}, with no facility limit and no \
                 headroom buffer; set facility_limit and headroom_buffer in the config if the business has them."
        ),
        "Aged export due dates are read as YYYY-MM-DD or day first (DD/MM/YYYY).".into(),
    ];
    let (mut receipts, receivables_prediction) = if let Some((open, paid, received)) = history {
        let (flows, summary) = history::predict(
            open,
            paid,
            received,
            window_start,
            weeks,
            &mut read,
            &mut assumptions,
        )?;
        (flows, Some(summary))
    } else {
        let (flows, sentence) = aged_flows(
            receivables,
            window_start,
            weeks,
            "receivables",
            "received",
            &mut read,
        )?;
        assumptions.push(sentence);
        (flows, None)
    };
    let (mut disbursements, payment_assumption) =
        aged_flows(payables, window_start, weeks, "payables", "paid", &mut read)?;
    assumptions.push(payment_assumption);
    let bas_assumption = assumptions.len();
    let (bas, accounts) = if bas_accounts.is_empty() {
        (None, Accounts::new())
    } else {
        let (raw, accounts) = balance(&report.rows, bas_accounts, "BAS account")?;
        require_disjoint(&banks, &accounts, "bank_accounts and bas_accounts")?;
        let (bas, sentence) = tax.bas(
            bas_accounts,
            amount(&-raw, "BAS balance")?,
            balance_date,
            window_start,
            weeks,
        )?;
        bas.add_flow(&mut receipts, &mut disbursements);
        assumptions.push(sentence);
        (Some(bas), accounts)
    };
    let paygw = if tax.paygw_accounts.is_empty() {
        None
    } else {
        let (paygw, sentence) = tax.paygw(
            &report.rows,
            &banks,
            &accounts,
            balance_date,
            window_start,
            weeks,
        )?;
        paygw.add_flow(&mut receipts, &mut disbursements);
        assumptions.push(sentence);
        Some(paygw)
    };
    let payroll = extra
        .payroll
        .as_deref()
        .map(|items| {
            schedules::payroll(
                items,
                window_start,
                weeks,
                tax,
                &mut disbursements,
                &mut assumptions,
            )
        })
        .transpose()?;
    if bas.is_none() {
        let has_paygw = paygw.is_some()
            || payroll
                .as_ref()
                .is_some_and(|p| p.payg_withholding_total > 0.0);
        assumptions.insert(
            bas_assumption,
            if has_paygw {
                "No BAS accounts were named, so the config holds no opening BAS payment.".into()
            } else {
                "No BAS accounts were named, so the config holds no GST or PAYG payment.".into()
            },
        );
    }
    let loans = extra
        .loans
        .as_deref()
        .map(|items| {
            schedules::loans(
                items,
                window_start,
                weeks,
                &mut disbursements,
                &mut assumptions,
            )
        })
        .transpose()?;
    let missing = match (payroll.is_some(), loans.is_some()) {
        (false, false) => {
            "Payroll, super guarantee and other recurring costs are not derived: these exports do not date them, so add them"
        }
        (true, false) => {
            "Loan repayments and other unscheduled recurring costs are not derived: add them"
        }
        (false, true) => {
            "Payroll, super guarantee and other unscheduled recurring costs are not derived: add them"
        }
        (true, true) => {
            "Other unscheduled recurring costs (such as rent, utilities and subscriptions) are not derived: add them"
        }
    };
    assumptions.push(format!(
        "{missing} to the config before relying on the forecast."
    ));
    let receipt = Cash13ExportReceipt {
        opening_cash,
        window_start,
        weeks,
        receipts: total(&receipts, "receipts total")?,
        disbursements: total(&disbursements, "disbursements total")?,
        bas: match &bas {
            Some(Cash13ExportTax {
                period: Cash13TaxPeriod::QuarterEnd(day),
                due_date,
                amount,
                week,
            }) => Some(Cash13ExportBas {
                quarter_end: *day,
                due_date: *due_date,
                amount: *amount,
                week: *week,
            }),
            _ => None,
        },
        assumptions,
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
    Ok(Cash13TaxExport {
        weekly: Cash13Export { config, receipt },
        bas,
        paygw,
        payroll,
        loans,
        receivables_prediction,
    })
}
