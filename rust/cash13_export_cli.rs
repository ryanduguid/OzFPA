//! Command-line and JSON receipt for the standalone Xero import.

use std::{
    error::Error,
    ffi::{OsStr, OsString},
    fmt::Write as _,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use au_fpa_pack::{
    BasCycle, Cash13ExportFiles, Cash13ExportOptions, Cash13TaxOptions, LodgmentChannel,
    PaygWithholder, cash13_config_from_export_files,
};
use chrono::NaiveDate;
use serde::{Serialize, Serializer, ser::Error as _};
use serde_json::{Value, json, value::RawValue};

use crate::python_text::{float_text, iso_date, quote};

const COMMAND: &str = "cash13-from-export";
const HELP: &str = "Usage: au-fpa-pack cash13-from-export [ROOT] --balance-sheet FILE
       --bank-account NAME --window-start DATE --out FILE
       [--balance-sheet-date DATE] [--receivables FILE] [--payables FILE] [--bas-account NAME] [--weeks N]
       [--bas-cycle quarterly|monthly] [--lodgment-channel original|online|agent] [--december-agent-date]
       [--paygw-account NAME] [--paygw-withholder small|medium] [--deferred-bas-payer]
       [--payroll FILE] [--loans FILE] [--paid-invoices FILE --paid-receipts FILE]

Opening balances must be dated the day before the forecast. Supply --balance-sheet-date for flat files.
Repeat --bank-account, --bas-account and --paygw-account for each selected account.
ROOT defaults to the current directory and identifies the workspace in the receipt.
Input and output paths are relative to the current directory.
The output must be a new .yaml or .yml file.";

const FLAGS: &[&str] = &[
    "--balance-sheet",
    "--balance-sheet-date",
    "--bank-account",
    "--window-start",
    "--out",
    "--receivables",
    "--payables",
    "--payroll",
    "--loans",
    "--paid-invoices",
    "--paid-receipts",
    "--bas-account",
    "--bas-cycle",
    "--lodgment-channel",
    "--december-agent-date",
    "--paygw-account",
    "--paygw-withholder",
    "--deferred-bas-payer",
    "--weeks",
];

struct Options {
    root: PathBuf,
    balance_sheet: PathBuf,
    balance_sheet_date: Option<NaiveDate>,
    bank_accounts: Vec<String>,
    window_start: NaiveDate,
    receivables: Option<PathBuf>,
    payables: Option<PathBuf>,
    bas_accounts: Vec<String>,
    tax: Cash13TaxOptions,
    files: Cash13ExportFiles,
    weeks: usize,
    out: PathBuf,
}

fn option_name(text: &str) -> Result<&'static str, String> {
    if let Some(&flag) = FLAGS.iter().find(|&&flag| flag == text) {
        return Ok(flag);
    }
    let mut matches = FLAGS.iter().copied().filter(|flag| flag.starts_with(text));
    match (matches.next(), matches.next()) {
        (Some(flag), None) => Ok(flag),
        (None, _) => Err(format!("unrecognized arguments: {text}")),
        _ => Err(format!("ambiguous option: {text}")),
    }
}

fn parse(args: &[OsString]) -> Result<Options, String> {
    let (mut root, mut balance_sheet, mut window_start, mut out) = (None, None, None, None);
    let mut balance_sheet_date = None;
    let (mut receivables, mut payables) = (None, None);
    let (mut bank_accounts, mut bas_accounts) = (Vec::new(), Vec::new());
    let mut weeks = 13;
    let mut tax = Cash13TaxOptions::default();
    let mut files = Cash13ExportFiles::default();
    let mut positional = false;
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        if !positional && arg == "--" {
            positional = true;
            continue;
        }
        if positional || !arg.as_encoded_bytes().starts_with(b"-") || arg == "-" {
            if root.replace(PathBuf::from(arg)).is_some() {
                return Err(format!("unrecognized arguments: {}", arg.to_string_lossy()));
            }
            continue;
        }
        let arg = arg.to_str().ok_or("option must be UTF-8")?;
        let (name, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(name, value)| (name, Some(OsStr::new(value))));
        let flag = option_name(name)?;
        if matches!(flag, "--december-agent-date" | "--deferred-bas-payer") {
            if inline.is_some() {
                return Err(format!("argument {flag} takes no value"));
            }
            if flag == "--december-agent-date" {
                tax.december_agent_date = true;
            } else {
                tax.deferred_bas_payer = true;
            }
            continue;
        }
        let value = inline
            .or_else(|| {
                let next = args.peek()?;
                if next.as_encoded_bytes().starts_with(b"--") || *next == "-h" {
                    None
                } else {
                    args.next().map(OsString::as_os_str)
                }
            })
            .ok_or_else(|| format!("argument {flag}: expected one argument"))?;
        let text = || {
            value
                .to_str()
                .ok_or_else(|| format!("argument {flag}: expected UTF-8 text"))
        };
        let date = || {
            let value = text()?;
            iso_date(value).ok_or_else(|| {
                format!(
                    "argument {flag}: invalid fromisoformat value: {}",
                    quote(value)
                )
            })
        };
        match flag {
            "--balance-sheet" => balance_sheet = Some(value.into()),
            "--balance-sheet-date" => balance_sheet_date = Some(date()?),
            "--bank-account" => bank_accounts.push(text()?.to_owned()),
            "--bas-account" => bas_accounts.push(text()?.to_owned()),
            "--paygw-account" => tax.paygw_accounts.push(text()?.to_owned()),
            "--bas-cycle" => {
                tax.bas_cycle = match text()? {
                    "quarterly" => BasCycle::Quarterly,
                    "monthly" => BasCycle::Monthly,
                    _ => return Err("argument --bas-cycle must be quarterly or monthly".into()),
                }
            }
            "--lodgment-channel" => {
                tax.lodgment_channel = match text()? {
                    "original" => LodgmentChannel::Original,
                    "online" => LodgmentChannel::Online,
                    "agent" => LodgmentChannel::Agent,
                    _ => {
                        return Err(
                            "argument --lodgment-channel must be original, online or agent".into(),
                        );
                    }
                }
            }
            "--paygw-withholder" => {
                tax.paygw_withholder = Some(match text()? {
                    "small" => PaygWithholder::Small,
                    "medium" => PaygWithholder::Medium,
                    _ => return Err("argument --paygw-withholder must be small or medium".into()),
                })
            }
            "--receivables" => receivables = Some(value.into()),
            "--payables" => payables = Some(value.into()),
            "--payroll" => files.payroll = Some(value.into()),
            "--loans" => files.loans = Some(value.into()),
            "--paid-invoices" => files.paid_invoices = Some(value.into()),
            "--paid-receipts" => files.paid_receipts = Some(value.into()),
            "--out" => out = Some(value.into()),
            "--weeks" => {
                let value = text()?;
                weeks = usize::try_from(value.parse::<i64>().map_err(|_| {
                    format!("argument --weeks: invalid int value: {}", quote(value))
                })?)
                .unwrap_or(0);
            }
            "--window-start" => window_start = Some(date()?),
            _ => unreachable!("checked option name"),
        }
    }
    let missing = [
        (balance_sheet.is_none(), "--balance-sheet"),
        (bank_accounts.is_empty(), "--bank-account"),
        (window_start.is_none(), "--window-start"),
        (out.is_none(), "--out"),
    ]
    .into_iter()
    .filter_map(|(missing, flag)| missing.then_some(flag))
    .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(format!(
            "the following arguments are required: {}",
            missing.join(", ")
        ));
    }
    Ok(Options {
        root: root.unwrap_or_else(|| PathBuf::from(".")),
        balance_sheet: balance_sheet.unwrap(),
        balance_sheet_date,
        bank_accounts,
        window_start: window_start.unwrap(),
        receivables,
        payables,
        bas_accounts,
        tax,
        files,
        weeks,
        out: out.unwrap(),
    })
}

pub(super) fn receipt_path(path: &Path, _requested: &Path) -> Result<String, String> {
    let text = path
        .to_str()
        .ok_or("the import receipt needs UTF-8 paths")?;
    #[cfg(windows)]
    if !_requested
        .as_os_str()
        .as_encoded_bytes()
        .starts_with(br"\\?\")
    {
        // Keep an explicit prefix and any prefix needed to reach the same object.
        let ordinary = text
            .strip_prefix(r"\\?\UNC\")
            .map(|rest| format!(r"\\{rest}"))
            .or_else(|| {
                text.strip_prefix(r"\\?\")
                    .filter(|rest| rest.as_bytes().get(1..3) == Some(br":\"))
                    .map(str::to_owned)
            });
        if let Some(ordinary) = ordinary
            && fs::canonicalize(&ordinary).is_ok_and(|resolved| resolved == path)
        {
            return Ok(ordinary);
        }
    }
    Ok(text.into())
}

fn export(options: Options) -> Result<Value, String> {
    let bank_accounts: Vec<_> = options.bank_accounts.iter().map(String::as_str).collect();
    let bas_accounts: Vec<_> = options.bas_accounts.iter().map(String::as_str).collect();
    let export = cash13_config_from_export_files(
        Cash13ExportOptions {
            balance_sheet: &options.balance_sheet,
            balance_sheet_date: options.balance_sheet_date,
            bank_accounts: &bank_accounts,
            window_start: options.window_start,
            receivables: options.receivables.as_deref(),
            payables: options.payables.as_deref(),
            bas_accounts: &bas_accounts,
            weeks: options.weeks,
        },
        &options.tax,
        &options.files,
    )?;
    let mut data =
        serde_json::to_value(export.full_receipt()).map_err(|error| error.to_string())?;
    let destination = export.write_config(&options.out)?;
    data["config_path"] = receipt_path(&destination, &options.out)?.into();
    Ok(data)
}

// Preserve CPython's number spelling without changing the JSON value.
struct Receipt<'a>(&'a Value);

impl Serialize for Receipt<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Number(number) if number.is_f64() => {
                let text = float_text(number.as_f64().unwrap());
                RawValue::from_string(text)
                    .map_err(S::Error::custom)?
                    .serialize(serializer)
            }
            Value::Array(items) => serializer.collect_seq(items.iter().map(Receipt)),
            Value::Object(fields) => {
                serializer.collect_map(fields.iter().map(|(key, value)| (key, Receipt(value))))
            }
            value => value.serialize(serializer),
        }
    }
}

pub(super) fn write_receipt(mut stream: impl Write, value: &Value) -> Result<(), Box<dyn Error>> {
    let text = serde_json::to_string_pretty(&Receipt(value))?;
    let mut ascii = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch < '\u{7f}' {
            ascii.push(ch);
        } else {
            let mut code_units = [0; 2];
            for &mut unit in ch.encode_utf16(&mut code_units) {
                write!(ascii, "\\u{unit:04x}").expect("writing to a string");
            }
        }
    }
    writeln!(stream, "{ascii}")?;
    Ok(())
}

pub(super) fn run(args: &[OsString]) -> Result<ExitCode, Box<dyn Error>> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        writeln!(io::stdout().lock(), "{HELP}")?;
        return Ok(ExitCode::SUCCESS);
    }
    let options = match parse(args) {
        Ok(options) => options,
        Err(message) => {
            let error = json!({
                "schema_version": 1, "command": "usage", "ok": false,
                "error": {"type": "usage_error", "message": message},
            });
            write_receipt(io::stderr().lock(), &error)?;
            return Ok(ExitCode::from(2));
        }
    };
    let root = fs::canonicalize(&options.root).or_else(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            std::path::absolute(&options.root)
        } else {
            Err(error)
        }
    })?;
    let root = receipt_path(&root, &options.root)?;
    let (status, result) = match export(options) {
        Ok(data) => (
            ExitCode::SUCCESS,
            json!({
                "schema_version": 1, "command": COMMAND, "root": root, "ok": true, "data": data,
            }),
        ),
        Err(message) => (
            ExitCode::from(1),
            json!({
                "schema_version": 1, "command": COMMAND, "root": root, "ok": false,
                "error": {"type": "invalid_export", "message": message},
            }),
        ),
    };
    write_receipt(io::stdout().lock(), &result)?;
    Ok(status)
}
