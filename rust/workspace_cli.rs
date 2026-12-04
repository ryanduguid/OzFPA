use std::{
    env,
    error::Error,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Component, Path, PathBuf},
    process::ExitCode,
};

use au_fpa_pack::{inspect_data_files, profile_table};
use serde_json::{Value, json};

use crate::{
    cash13_export_cli::{receipt_path, write_receipt},
    python_text::quote,
};

fn parse(args: &[OsString], option: &str) -> Result<(PathBuf, Option<OsString>), String> {
    let mut root = None;
    let mut value = None;
    let mut positional = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if !positional && arg == "--" {
            positional = true;
            continue;
        }
        if !positional && let Some(text) = arg.to_str().filter(|text| text.starts_with("--")) {
            let (key, inline) = text
                .split_once('=')
                .map_or((text, None), |(key, value)| (key, Some(value)));
            if !option.starts_with(key) || key.len() < 3 {
                return Err(format!("unrecognized arguments: {text}"));
            }
            let argument = match inline {
                Some(text) => OsString::from(text),
                None => args
                    .next()
                    .filter(|part| !part.as_encoded_bytes().starts_with(b"--"))
                    .ok_or_else(|| format!("argument {option}: expected one argument"))?
                    .clone(),
            };
            value = Some(argument);
        } else if root.is_none()
            && (positional || !arg.as_encoded_bytes().starts_with(b"-") || arg == "-")
        {
            root = Some(PathBuf::from(arg));
        } else {
            return Err(format!("unrecognized arguments: {}", arg.to_string_lossy()));
        }
    }
    Ok((root.unwrap_or_else(|| PathBuf::from(".")), value))
}

fn positive_limit(value: Option<&OsStr>) -> Result<NonZeroUsize, String> {
    let Some(value) = value else {
        return Ok(NonZeroUsize::new(500).expect("positive default"));
    };
    let text = value.to_string_lossy();
    let number = text.trim();
    let digits = number.strip_prefix(['+', '-']).unwrap_or(number);
    if !digits
        .split('_')
        .all(|piece| !piece.is_empty() && piece.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err(format!(
            "argument --max-files: invalid int value: {}",
            quote(&text)
        ));
    }
    let number = number.replace('_', "");
    if let Ok(integer) = number.parse::<i128>()
        && integer <= 0
    {
        return Err("--max-files must be at least 1".into());
    }
    number
        .parse::<NonZeroUsize>()
        .map_err(|_| format!("argument --max-files: invalid int value: {}", quote(&text)))
}

pub(super) fn expand_user(path: &Path) -> PathBuf {
    path.strip_prefix("~")
        .ok()
        .and_then(|rest| env::home_dir().map(|home| home.join(rest)))
        .unwrap_or_else(|| path.to_owned())
}

pub(super) fn resolved(path: &Path) -> io::Result<PathBuf> {
    if let Ok(canonical) = fs::canonicalize(path) {
        return Ok(canonical);
    }
    let mut absolute = PathBuf::new();
    for part in std::path::absolute(path)?.components() {
        if matches!(part, Component::ParentDir) {
            absolute.pop();
        } else {
            absolute.push(part.as_os_str());
        }
    }
    Ok(absolute)
}

pub(super) fn usage(message: &str) -> Result<ExitCode, Box<dyn Error>> {
    write_receipt(
        io::stderr().lock(),
        &json!({
            "schema_version": 1, "command": "usage", "ok": false,
            "error": {"type": "usage_error", "message": message},
        }),
    )?;
    Ok(ExitCode::from(2))
}

pub(super) fn reply(
    command: &str,
    root: &str,
    result: Result<Value, (&str, String)>,
) -> Result<ExitCode, Box<dyn Error>> {
    reply_with_failure_data(command, root, result, None)
}

pub(super) fn reply_with_failure_data(
    command: &str,
    root: &str,
    result: Result<Value, (&str, String)>,
    failure_data: Option<Value>,
) -> Result<ExitCode, Box<dyn Error>> {
    let mut body =
        json!({"schema_version": 1, "command": command, "root": root, "ok": result.is_ok()});
    let status = match result {
        Ok(data) => {
            body["data"] = data;
            ExitCode::SUCCESS
        }
        Err((kind, message)) => {
            body["error"] = json!({"type": kind, "message": message});
            if let Some(data) = failure_data {
                body["data"] = data;
            }
            ExitCode::FAILURE
        }
    };
    write_receipt(io::stdout().lock(), &body)?;
    Ok(status)
}

pub(super) fn run(inspect: bool, args: &[OsString]) -> Result<ExitCode, Box<dyn Error>> {
    let (command, option, help) = if inspect {
        (
            "inspect-data",
            "--max-files",
            "Usage: au-fpa-pack inspect-data [ROOT] [--max-files COUNT]",
        )
    } else {
        (
            "source-profile",
            "--file",
            "Usage: au-fpa-pack source-profile [ROOT] --file FILE",
        )
    };
    if args
        .iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| arg == "--help" || arg == "-h")
    {
        writeln!(io::stdout().lock(), "{help}")?;
        return Ok(ExitCode::SUCCESS);
    }
    let (requested, value) = match parse(args, option) {
        Ok(options) => options,
        Err(message) => return usage(&message),
    };
    let limit = if inspect {
        match positive_limit(value.as_deref()) {
            Ok(limit) => Some(limit),
            Err(message) => return usage(&message),
        }
    } else if value.is_none() {
        return usage("the following arguments are required: --file");
    } else {
        None
    };
    let root = resolved(&expand_user(&requested))?;
    let root_text = receipt_path(&root, &requested)?;
    if let Some(limit) = limit {
        let result = match inspect_data_files(&root, limit) {
            Ok(value) => Ok(serde_json::to_value(value)?),
            Err(_) if !root.is_dir() => Err((
                "path_not_found",
                "inspection path is not a directory".into(),
            )),
            Err(error) => Err(("unexpected_error", error.to_string())),
        };
        return reply(command, &root_text, result.map(read_result));
    }
    let file = expand_user(Path::new(value.as_deref().expect("--file was checked")));
    let path = resolved(&Path::new(&root_text).join(&file))?;
    let display = receipt_path(&path, &file)?;
    let result = match profile_table(Path::new(&display)) {
        Ok(profile) => {
            let mut data = serde_json::to_value(profile)?;
            data["path"] = json!(display);
            Ok(data)
        }
        Err(message) => Err(("profile_failed", message)),
    };
    reply(command, &root_text, result.map(read_result))
}

fn read_result(mut data: Value) -> Value {
    data["writes_performed"] = json!(false);
    data
}
