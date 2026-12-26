//! Command-line and JSON receipt for the standalone Xero import.

use std::{
    error::Error,
    ffi::{OsStr, OsString},
    fmt::Write as _,
    fs,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

use au_fpa_pack::{
    BasCycle, Cash13ExportFiles, Cash13ExportOptions, Cash13TaxOptions, LodgmentChannel,
    PaygWithholder, cash13_config_from_export_files,
};
use jiff::civil::Date;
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
       [--receivables-account NAME] [--payables-account NAME]

Opening balances must be dated the day before the forecast. Supply --balance-sheet-date for flat files.
Repeat --bank-account, --bas-account, --paygw-account, --receivables-account and --payables-account
for each selected account. The last 2 compare a control account with its aged listing.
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
    "--receivables-account",
    "--payables-account",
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

struct Options<'a> {
    root: &'a Path,
    balance_sheet: &'a Path,
    window_start: Date,
    out: &'a Path,
    forecast: Forecast<'a>,
}

#[derive(Default)]
struct Forecast<'a> {
    balance_sheet_date: Option<Date>,
    bank_accounts: Vec<&'a str>,
    receivables: Option<&'a Path>,
    payables: Option<&'a Path>,
    bas_accounts: Vec<&'a str>,
    tax: Cash13TaxOptions,
    files: Cash13ExportFiles,
    weeks: usize,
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

fn text<'a>(flag: &str, value: &'a OsStr) -> Result<&'a str, String> {
    value
        .to_str()
        .ok_or_else(|| format!("argument {flag}: expected UTF-8 text"))
}

fn date(flag: &str, value: &OsStr) -> Result<Date, String> {
    let value = text(flag, value)?;
    iso_date(value).ok_or_else(|| {
        format!(
            "argument {flag}: invalid fromisoformat value: {}",
            quote(value)
        )
    })
}

impl<'a> Forecast<'a> {
    fn selection(&mut self, flag: &str, value: &'a str) -> Result<(), String> {
        match flag {
            "--bank-account" => self.bank_accounts.push(value),
            "--bas-account" => self.bas_accounts.push(value),
            "--paygw-account" => self.tax.paygw_accounts.push(value.to_owned()),
            "--receivables-account" => self.files.receivables_accounts.push(value.to_owned()),
            "--payables-account" => self.files.payables_accounts.push(value.to_owned()),
            "--bas-cycle" => {
                self.tax.bas_cycle = match value {
                    "quarterly" => BasCycle::Quarterly,
                    "monthly" => BasCycle::Monthly,
                    _ => return Err("argument --bas-cycle must be quarterly or monthly".into()),
                }
            }
            "--lodgment-channel" => {
                self.tax.lodgment_channel = match value {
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
            _ => {
                debug_assert_eq!(flag, "--paygw-withholder");
                self.tax.paygw_withholder = Some(match value {
                    "small" => PaygWithholder::Small,
                    "medium" => PaygWithholder::Medium,
                    _ => return Err("argument --paygw-withholder must be small or medium".into()),
                });
            }
        }
        Ok(())
    }

    fn set(&mut self, flag: &str, value: &'a OsStr) -> Result<(), String> {
        match flag {
            "--balance-sheet-date" => self.balance_sheet_date = Some(date(flag, value)?),
            "--receivables" => self.receivables = Some(Path::new(value)),
            "--payables" => self.payables = Some(Path::new(value)),
            "--payroll" => self.files.payroll = Some(value.into()),
            "--loans" => self.files.loans = Some(value.into()),
            "--paid-invoices" => self.files.paid_invoices = Some(value.into()),
            "--paid-receipts" => self.files.paid_receipts = Some(value.into()),
            "--weeks" => {
                let value = text(flag, value)?;
                let weeks = crate::integer_arg::<i64>(value).ok_or_else(|| {
                    format!("argument --weeks: invalid int value: {}", quote(value))
                })?;
                self.weeks = usize::try_from(weeks).unwrap_or(0);
            }
            _ => self.selection(flag, text(flag, value)?)?,
        }
        Ok(())
    }
}

fn argument<'a>(
    arg: &'a OsStr,
    args: &mut std::iter::Peekable<std::slice::Iter<'a, OsString>>,
    tax: &mut Cash13TaxOptions,
) -> Result<Option<(&'static str, &'a OsStr)>, String> {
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
        return Ok(None);
    }
    let value = inline
        .or_else(|| {
            args.next_if(|next| !next.as_encoded_bytes().starts_with(b"--") && *next != "-h")
                .map(OsString::as_os_str)
        })
        .ok_or_else(|| format!("argument {flag}: expected one argument"))?;
    Ok(Some((flag, value)))
}

fn parse(args: &[OsString]) -> Result<Options<'_>, String> {
    let (mut root, mut balance_sheet, mut window_start, mut out) = (None, None, None, None);
    let mut forecast = Forecast {
        weeks: 13,
        ..Default::default()
    };
    let mut positional = false;
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        if !positional && arg == "--" {
            positional = true;
        } else if crate::is_positional(arg, positional) {
            if root.replace(Path::new(arg)).is_some() {
                return Err(format!("unrecognized arguments: {}", arg.to_string_lossy()));
            }
        } else if let Some((flag, value)) = argument(arg, &mut args, &mut forecast.tax)? {
            match flag {
                "--balance-sheet" => balance_sheet = Some(Path::new(value)),
                "--window-start" => window_start = Some(date(flag, value)?),
                "--out" => out = Some(Path::new(value)),
                _ => forecast.set(flag, value)?,
            }
        }
    }
    let missing = [
        (balance_sheet.is_none(), "--balance-sheet"),
        (forecast.bank_accounts.is_empty(), "--bank-account"),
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
        root: root.unwrap_or_else(|| Path::new(".")),
        balance_sheet: balance_sheet.unwrap(),
        window_start: window_start.unwrap(),
        forecast,
        out: out.unwrap(),
    })
}

pub(super) fn receipt_path(path: &Path, _requested: &Path) -> Result<String, String> {
    let text = path
        .to_str()
        .ok_or("the import receipt needs UTF-8 paths")?;
    #[cfg(windows)]
    {
        // Keep explicit verbatim paths and prefixes needed to reach the same object.
        const PREFIX: &str = "\\\\?\\";
        if !_requested
            .as_os_str()
            .as_encoded_bytes()
            .starts_with(PREFIX.as_bytes())
            && let Some(rest) = text.strip_prefix(PREFIX)
        {
            let ordinary = rest
                .strip_prefix("UNC\\")
                .map(|share| format!(r"\\{share}"))
                .or_else(|| (rest.as_bytes().get(1..3) == Some(b":\\")).then(|| rest.to_owned()));
            if let Some(ordinary) = ordinary
                && fs::canonicalize(&ordinary).is_ok_and(|resolved| resolved == path)
            {
                return Ok(ordinary);
            }
        }
    }
    Ok(text.into())
}

fn export(options: Options<'_>) -> Result<Value, String> {
    let forecast = options.forecast;
    let export = cash13_config_from_export_files(
        Cash13ExportOptions {
            balance_sheet: options.balance_sheet,
            balance_sheet_date: forecast.balance_sheet_date,
            bank_accounts: &forecast.bank_accounts,
            window_start: options.window_start,
            receivables: forecast.receivables,
            payables: forecast.payables,
            bas_accounts: &forecast.bas_accounts,
            weeks: forecast.weeks,
        },
        &forecast.tax,
        &forecast.files,
    )?;
    let mut data =
        serde_json::to_value(export.full_receipt()).map_err(|error| error.to_string())?;
    let destination = export.write_config(options.out)?;
    data["config_path"] = receipt_path(&destination, options.out)?.into();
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
    let root = fs::canonicalize(options.root).or_else(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            std::path::absolute(options.root)
        } else {
            Err(error)
        }
    })?;
    let root = receipt_path(&root, options.root)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_weeks_accept_separators_only_between_digits() {
        let mut args = [
            "--balance-sheet=bs.csv",
            "--bank-account=090",
            "--window-start=2026-10-01",
            "--out=result.yaml",
            "--weeks= +0_1_2 ",
        ]
        .map(OsString::from);
        assert_eq!(parse(&args).unwrap().forecast.weeks, 12);
        args[4] = "--weeks= -0_1 ".into();
        assert_eq!(parse(&args).unwrap().forecast.weeks, 0);
        for bad in [
            "_13",
            "1__3",
            "13_",
            "+_13",
            "1_ 3",
            "1.3",
            "9223372036854775808",
        ] {
            let args = [OsString::from("--weeks"), OsString::from(bad)];
            assert_eq!(
                parse(&args).err().unwrap(),
                format!("argument --weeks: invalid int value: {}", quote(bad))
            );
        }
    }
}
