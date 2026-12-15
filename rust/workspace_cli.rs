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

fn parse<'a>(args: &'a [OsString], option: &str) -> Result<(&'a Path, Option<&'a OsStr>), String> {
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
                Some(text) => OsStr::new(text),
                None => args
                    .next()
                    .filter(|part| !part.as_encoded_bytes().starts_with(b"--"))
                    .map(OsString::as_os_str)
                    .ok_or_else(|| format!("argument {option}: expected one argument"))?,
            };
            value = Some(argument);
        } else if root.is_none() && crate::is_positional(arg, positional) {
            root = Some(Path::new(arg));
        } else {
            return Err(format!("unrecognized arguments: {}", arg.to_string_lossy()));
        }
    }
    Ok((root.unwrap_or_else(|| Path::new(".")), value))
}

fn positive_limit(value: Option<&OsStr>) -> Result<NonZeroUsize, String> {
    let Some(value) = value else {
        return Ok(NonZeroUsize::new(500).expect("positive default"));
    };
    let text = value.to_string_lossy();
    let invalid = || format!("argument --max-files: invalid int value: {}", quote(&text));
    let number = crate::integer_arg::<i128>(&text).ok_or_else(invalid)?;
    if number <= 0 {
        return Err("--max-files must be at least 1".into());
    }
    usize::try_from(number)
        .ok()
        .and_then(NonZeroUsize::new)
        .ok_or_else(invalid)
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
        match positive_limit(value) {
            Ok(limit) => Some(limit),
            Err(message) => return usage(&message),
        }
    } else if value.is_none() {
        return usage("the following arguments are required: --file");
    } else {
        None
    };
    let root = resolved(&expand_user(requested))?;
    let root_text = receipt_path(&root, requested)?;
    if let Some(limit) = limit {
        return inspect_folder(command, &root, &root_text, limit);
    }
    profile_file(command, &root_text, value.expect("--file was checked"))
}

fn inspect_result(
    root: &Path,
    outcome: io::Result<au_fpa_pack::DataInspection>,
) -> Result<Result<Value, (&'static str, String)>, serde_json::Error> {
    match outcome {
        Ok(value) => Ok(Ok(serde_json::to_value(value)?)),
        Err(_) if !root.is_dir() => Ok(Err((
            "path_not_found",
            "inspection path is not a directory".into(),
        ))),
        Err(error) => Ok(Err(("unexpected_error", error.to_string()))),
    }
}

fn inspect_folder(
    command: &str,
    root: &Path,
    root_text: &str,
    limit: NonZeroUsize,
) -> Result<ExitCode, Box<dyn Error>> {
    let result = inspect_result(root, inspect_data_files(root, limit))?;
    reply(command, root_text, result.map(read_result))
}

fn profile_file(
    command: &str,
    root_text: &str,
    requested: &OsStr,
) -> Result<ExitCode, Box<dyn Error>> {
    let file = expand_user(Path::new(requested));
    let path = resolved(&Path::new(root_text).join(&file))?;
    let display = receipt_path(&path, &file)?;
    let result = match profile_table(Path::new(&display)) {
        Ok(profile) => {
            let mut data = serde_json::to_value(profile)?;
            data["path"] = json!(display);
            Ok(data)
        }
        Err(message) => Err(("profile_failed", message)),
    };
    reply(command, root_text, result.map(read_result))
}

fn read_result(mut data: Value) -> Value {
    data["writes_performed"] = json!(false);
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_result_maps_directory_io_error_to_unexpected_error() {
        let dir = tempfile::tempdir().unwrap();
        let err = inspect_result(dir.path(), Err(io::Error::other("boom")))
            .unwrap()
            .unwrap_err();
        assert_eq!(err.0, "unexpected_error");
        assert_eq!(err.1, "boom");
    }
}
