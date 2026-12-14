//! Derive a weekly forecast from a Xero balance sheet and optional aged CSVs.

use std::{
    fmt::Write as _,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

use bigdecimal::BigDecimal;
use chrono::{Datelike, NaiveDate};
use serde::Serialize;

use crate::{
    Config, Flow, PaygWithholder,
    gst::{Channel, Cycle},
    inputs::horizon,
    python_text::{float_text, printable},
    xero_csv,
    xero_report::{self, XeroRow},
};

#[cfg(test)]
#[path = "cash13_exports_tests.rs"]
mod tests;

#[path = "cash13_exports_aged.rs"]
mod aged;
#[path = "cash13_history.rs"]
mod history;
#[path = "cash13_schedules.rs"]
mod schedules;
#[path = "cash13_exports_tax.rs"]
mod tax;

use aged::{aged_flows, read_aged};
use tax::{Accounts, amount, balance, balance_date_origin, decimal, require_disjoint, two_places};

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

type HistoryPaths<'a> = (&'a Path, &'a Path, &'a Path);

fn validate_export_inputs<'a>(
    options: &Cash13ExportOptions<'a>,
    tax: &Cash13TaxOptions,
    extra: &Supplements<'a>,
) -> Result<(NaiveDate, Option<HistoryPaths<'a>>), String> {
    if options.bank_accounts.is_empty() {
        return Err("name at least one bank account in the balance sheet export".into());
    }
    if !(1..=52).contains(&options.weeks) {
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
            options
                .receivables
                .ok_or("paid_invoices and paid_receipts require a receivables export")?,
            paid,
            received,
        )),
        _ => return Err("paid_invoices and paid_receipts must be supplied together".into()),
    };
    let balance_date = options
        .window_start
        .pred_opt()
        .filter(|day| day.year() >= 1 && options.window_start.year() <= 9999)
        .ok_or("window_start must have a prior day in years 1 to 9999")?;
    Ok((balance_date, history))
}

fn add_opening_tax(
    rows: &[XeroRow],
    banks: &Accounts<'_>,
    options: &Cash13ExportOptions<'_>,
    tax: &Cash13TaxOptions,
    balance_date: NaiveDate,
    flows: (&mut Vec<Flow>, &mut Vec<Flow>, &mut Vec<String>),
) -> Result<(Option<Cash13ExportTax>, Option<Cash13ExportTax>), String> {
    let (receipts, disbursements, assumptions) = flows;
    let (bas, accounts) = if options.bas_accounts.is_empty() {
        (None, Accounts::new())
    } else {
        let (raw, accounts) = balance(rows, options.bas_accounts, "BAS account")?;
        require_disjoint(banks, &accounts, "bank_accounts and bas_accounts")?;
        let (bas, sentence) = tax.bas(
            options.bas_accounts,
            amount(&-raw, "BAS balance")?,
            balance_date,
            options.window_start,
            options.weeks,
        )?;
        bas.add_flow(receipts, disbursements);
        assumptions.push(sentence);
        (Some(bas), accounts)
    };
    let paygw = if tax.paygw_accounts.is_empty() {
        None
    } else {
        let (paygw, sentence) = tax.paygw(
            rows,
            banks,
            &accounts,
            balance_date,
            options.window_start,
            options.weeks,
        )?;
        paygw.add_flow(receipts, disbursements);
        assumptions.push(sentence);
        Some(paygw)
    };
    Ok((bas, paygw))
}

fn append_unscheduled_assumptions(
    assumptions: &mut Vec<String>,
    bas_assumption: usize,
    has_bas: bool,
    has_paygw: bool,
    has_payroll: bool,
    has_loans: bool,
) {
    if !has_bas {
        assumptions.insert(
            bas_assumption,
            if has_paygw {
                "No BAS accounts were named, so the config holds no opening BAS payment.".into()
            } else {
                "No BAS accounts were named, so the config holds no GST or PAYG payment.".into()
            },
        );
    }
    let missing = match (has_payroll, has_loans) {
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
}

fn build_export_receipt(
    opening_cash: f64,
    window_start: NaiveDate,
    weeks: usize,
    receipts: &[Flow],
    disbursements: &[Flow],
    bas: &Option<Cash13ExportTax>,
    assumptions: Vec<String>,
) -> Result<Cash13ExportReceipt, String> {
    Ok(Cash13ExportReceipt {
        opening_cash,
        window_start,
        weeks,
        receipts: total(receipts, "receipts total")?,
        disbursements: total(disbursements, "disbursements total")?,
        bas: match bas {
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
    })
}

fn load_receivables(
    options: &Cash13ExportOptions<'_>,
    history: Option<(&Path, &Path, &Path)>,
    read: &mut impl FnMut(&Path) -> io::Result<String>,
    assumptions: &mut Vec<String>,
) -> Result<(Vec<Flow>, Option<ReceivablesPrediction>), String> {
    if let Some((open, paid, received)) = history {
        let (flows, summary) = history::predict(
            open,
            paid,
            received,
            options.window_start,
            options.weeks,
            read,
            assumptions,
        )?;
        Ok((flows, Some(summary)))
    } else {
        let (flows, sentence) = aged_flows(
            options.receivables,
            options.window_start,
            options.weeks,
            "receivables",
            "received",
            read,
        )?;
        assumptions.push(sentence);
        Ok((flows, None))
    }
}

fn add_supplements(
    extra: &Supplements<'_>,
    options: &Cash13ExportOptions<'_>,
    tax: &Cash13TaxOptions,
    disbursements: &mut Vec<Flow>,
    assumptions: &mut Vec<String>,
) -> Result<(Option<PayrollSummary>, Option<LoanSummary>), String> {
    let payroll = extra
        .payroll
        .as_deref()
        .map(|items| {
            schedules::payroll(
                items,
                options.window_start,
                options.weeks,
                tax,
                disbursements,
                assumptions,
            )
        })
        .transpose()?;
    let loans = extra
        .loans
        .as_deref()
        .map(|items| {
            schedules::loans(
                items,
                options.window_start,
                options.weeks,
                disbursements,
                assumptions,
            )
        })
        .transpose()?;
    Ok((payroll, loans))
}

fn opening_assumptions(
    options: &Cash13ExportOptions<'_>,
    balance_date: NaiveDate,
    origin: &str,
) -> Vec<String> {
    vec![
        format!(
            "Opening cash is the balance sheet total of {} as at {balance_date} ({origin}), the day before window_start.",
            options.bank_accounts.join(", ")
        ),
        format!(
            "The forecast runs {} weeks from {}, with no facility limit and no \
             headroom buffer; set facility_limit and headroom_buffer in the config if the business has them.",
            options.weeks, options.window_start
        ),
        "Aged export due dates are read as YYYY-MM-DD or day first (DD/MM/YYYY).".into(),
    ]
}

type ExportExtras = (
    Option<PayrollSummary>,
    Option<LoanSummary>,
    Option<ReceivablesPrediction>,
);

fn finalize_export(
    opening_cash: f64,
    options: &Cash13ExportOptions<'_>,
    bas_assumption: usize,
    flows: (Vec<Flow>, Vec<Flow>, Vec<String>),
    taxes: (Option<Cash13ExportTax>, Option<Cash13ExportTax>),
    extras: ExportExtras,
) -> Result<Cash13TaxExport, String> {
    let ((receipts, disbursements, mut assumptions), (bas, paygw)) = (flows, taxes);
    let (payroll, loans, receivables_prediction) = extras;
    let has_paygw = paygw.is_some()
        || payroll
            .as_ref()
            .is_some_and(|p| p.payg_withholding_total > 0.0);
    append_unscheduled_assumptions(
        &mut assumptions,
        bas_assumption,
        bas.is_some(),
        has_paygw,
        payroll.is_some(),
        loans.is_some(),
    );
    let receipt = build_export_receipt(
        opening_cash,
        options.window_start,
        options.weeks,
        &receipts,
        &disbursements,
        &bas,
        assumptions,
    )?;
    let config = Config {
        opening_cash,
        weeks: options.weeks,
        receipts,
        disbursements,
        facility_limit: None,
        headroom_buffer: 0.0,
        window_start: Some(options.window_start),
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

pub(crate) fn from_exports(
    options: Cash13ExportOptions<'_>,
    tax: &Cash13TaxOptions,
    extra: Supplements<'_>,
    mut read: impl FnMut(&Path) -> io::Result<String>,
) -> Result<Cash13TaxExport, String> {
    let (balance_date, history) = validate_export_inputs(&options, tax, &extra)?;
    let report = xero_report::read_report(options.balance_sheet, false, &mut read)?;
    let origin = balance_date_origin(
        &report.period,
        options.balance_sheet_date,
        balance_date,
        options.window_start,
    )?;
    let (cash, banks) = balance(&report.rows, options.bank_accounts, "bank account")?;
    let opening_cash = amount(&cash, "opening cash")?;
    let mut assumptions = opening_assumptions(&options, balance_date, origin);
    let (mut receipts, receivables_prediction) =
        load_receivables(&options, history, &mut read, &mut assumptions)?;
    let (mut disbursements, payment_assumption) = aged_flows(
        options.payables,
        options.window_start,
        options.weeks,
        "payables",
        "paid",
        &mut read,
    )?;
    assumptions.push(payment_assumption);
    let bas_assumption = assumptions.len();
    let (bas, paygw) = add_opening_tax(
        &report.rows,
        &banks,
        &options,
        tax,
        balance_date,
        (&mut receipts, &mut disbursements, &mut assumptions),
    )?;
    let (payroll, loans) =
        add_supplements(&extra, &options, tax, &mut disbursements, &mut assumptions)?;
    finalize_export(
        opening_cash,
        &options,
        bas_assumption,
        (receipts, disbursements, assumptions),
        (bas, paygw),
        (payroll, loans, receivables_prediction),
    )
}
