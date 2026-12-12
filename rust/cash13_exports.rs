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

// Keep each shortest decimal spelling exact until opposite balances have cancelled.
fn add_amount(total: BigDecimal, amount: f64) -> BigDecimal {
    let decimal: BigDecimal = float_text(amount).parse().expect("finite decimal amount");
    total + decimal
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
            total = add_amount(total, row.amount);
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
            later = add_amount(later, value);
            continue;
        };
        if due < start {
            overdue_count += 1;
            overdue = add_amount(overdue, value);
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
        let withholder = self
            .paygw_withholder
            .ok_or("paygw_accounts requires paygw_withholder ('small' or 'medium')")?;
        let keys: Vec<_> = self.paygw_accounts.iter().map(String::as_str).collect();
        let (raw, accounts) = balance(rows, &keys, "PAYGW account")?;
        require_disjoint(bas, &accounts, "bas_accounts and paygw_accounts")?;
        require_disjoint(banks, &accounts, "bank_accounts and paygw_accounts")?;
        let due_date = PaygDueRule {
            withholder,
            deferred_bas_payer: self.deferred_bas_payer,
            channel: self.lodgment_channel,
            december_agent_date: self.december_agent_date,
        }
        .due_date(day)?;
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
    let value = flows.iter().fold(BigDecimal::zero(), |total, flow| {
        add_amount(total, flow.amount)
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
    Ok(cash13_config_from_exports_with_tax(options, &Cash13TaxOptions::default())?.weekly)
}

/// Set the BAS cycle and lodgment channel and optionally settle separate withholding accounts.
pub fn cash13_config_from_exports_with_tax(
    options: Cash13ExportOptions<'_>,
    tax: &Cash13TaxOptions,
) -> Result<Cash13TaxExport, String> {
    from_exports(options, tax, |path| std::fs::read_to_string(path))
}

pub(crate) fn from_exports(
    options: Cash13ExportOptions<'_>,
    tax: &Cash13TaxOptions,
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
    let mut assumptions = vec![
        format!(
            "Opening cash is the balance sheet total of {bank_names} as at {balance_date} ({origin}), the day before window_start."
        ),
        format!(
            "The forecast runs {weeks} weeks from {window_start}, with no facility limit and no \
                 headroom buffer; set facility_limit and headroom_buffer in the config if the business has them."
        ),
        "Aged export due dates are read as YYYY-MM-DD or day first (DD/MM/YYYY).".into(),
        receipt_assumption,
        payment_assumption,
    ];
    let (bas, accounts) = if bas_accounts.is_empty() {
        assumptions.push(if tax.paygw_accounts.is_empty() {
            "No BAS accounts were named, so the config holds no GST or PAYG payment.".into()
        } else {
            "No BAS accounts were named, so the config holds no opening BAS payment.".into()
        });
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
    assumptions.push(
        "Payroll, super guarantee and other recurring costs are not derived: these exports do not \
             date them, so add them to the config before relying on the forecast."
            .into(),
    );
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
    })
}
