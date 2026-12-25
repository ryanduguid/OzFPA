//! Derive a weekly forecast from a Xero balance sheet and optional aged CSVs.

use std::{
    fmt::Write as _,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

use jiff::civil::Date;
use serde::Serialize;

use crate::{
    Config, PaygWithholder,
    gst::{Channel, Cycle},
    inputs::horizon,
    python_text::{float_text, printable},
    xero_csv,
};

#[cfg(test)]
#[path = "cash13_exports_tests.rs"]
mod tests;

#[path = "cash13_exports_aged.rs"]
mod aged;
#[path = "cash13_exports_build.rs"]
mod build;
#[path = "cash13_history.rs"]
mod history;
#[path = "cash13_schedules.rs"]
mod schedules;
#[path = "cash13_exports_tax.rs"]
mod tax;

use aged::{LedgerComparison, aged_flows, compare_with_ledger, read_aged};
use tax::{Accounts, amount, balance, balance_date_origin, decimal, require_disjoint, two_places};

pub(crate) use build::from_exports;
pub use build::{
    cash13_config_from_export_files, cash13_config_from_exports,
    cash13_config_from_exports_with_tax,
};
pub use history::ReceivablesPrediction;
pub use schedules::{BreachRisk, LoanSummary, PayrollSummary, UnresolvedDueDate};

/// Optional schedule lists (YAML), completed invoice history (CSV) and the control accounts
/// to compare with the aged listings.
#[derive(Default)]
pub struct Cash13ExportFiles {
    pub payroll: Option<PathBuf>,
    pub loans: Option<PathBuf>,
    pub paid_invoices: Option<PathBuf>,
    pub paid_receipts: Option<PathBuf>,
    pub receivables_accounts: Vec<String>,
    pub payables_accounts: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Supplements<'a> {
    pub payroll: Option<Vec<schedules::Payroll>>,
    pub loans: Option<Vec<schedules::Loan>>,
    pub paid_invoices: Option<&'a Path>,
    pub paid_receipts: Option<&'a Path>,
    pub receivables_accounts: Vec<String>,
    pub payables_accounts: Vec<String>,
}

/// Input paths, account selectors and forecast window for an offline import.
pub struct Cash13ExportOptions<'a> {
    pub balance_sheet: &'a Path,
    /// Required for flat exports. If the file prints a day, any supplied date must agree.
    pub balance_sheet_date: Option<Date>,
    pub bank_accounts: &'a [&'a str],
    pub window_start: Date,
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
    pub window_start: Date,
    pub weeks: usize,
    pub receipts: Cash13ExportTotal,
    pub disbursements: Cash13ExportTotal,
    pub bas: Option<Cash13ExportBas>,
    pub assumptions: Vec<String>,
}

/// Quarterly BAS payment or refund, with its forecast week when included.
#[derive(Debug, Serialize)]
pub struct Cash13ExportBas {
    pub quarter_end: Date,
    pub due_date: Date,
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
    pub window_start: Date,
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
    QuarterEnd(Date),
    PeriodEnd(Date),
    AsAt(Date),
}

/// Opening BAS or PAYG withholding payment or refund, with its forecast week when included.
#[derive(Debug, Serialize)]
pub struct Cash13ExportTax {
    #[serde(flatten)]
    pub period: Cash13TaxPeriod,
    pub due_date: Date,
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
                        .expect("serialize YAML label");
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
        // Never empty: the build always notes the costs it does not derive.
        yaml.push_str("notes:\n");
        for note in &self.config.notes {
            writeln!(yaml, "- {}", yaml_label(note)).expect("writing to a string");
        }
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

pub(crate) fn save_new(path: &Path, text: &[u8]) -> io::Result<()> {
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
