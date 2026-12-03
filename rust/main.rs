#![forbid(unsafe_code)]

use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

const USAGE: &str = "Usage: au-fpa-pack cash13 CONFIG.yaml [--scenarios SCENARIOS.yaml]\n       au-fpa-pack cash-floor-bands CONFIG.yaml\n       au-fpa-pack collections CONFIG.yaml\n       au-fpa-pack risk-week-actions CONFIG.yaml";

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn forecast(
    config: &Path,
    args: &[std::ffi::OsString],
) -> Result<String, Box<dyn std::error::Error>> {
    let alternatives = match args {
        [] => None,
        [flag, file] if flag == "--scenarios" => Some(read(file.as_ref())?),
        _ => return Err(USAGE.into()),
    };
    let result = au_fpa_pack::cash13(&read(config)?, alternatives.as_deref())?;
    Ok(serde_json::to_string(&result)?)
}

fn single_file(
    command: &std::ffi::OsStr,
    config: &Path,
) -> Result<String, Box<dyn std::error::Error>> {
    if command == "collections" {
        let result = au_fpa_pack::collections(&read(config)?)?;
        Ok(serde_json::to_string(&result)?)
    } else if command == "risk-week-actions" {
        let result = au_fpa_pack::risk_week_actions(&read(config)?)?;
        Ok(serde_json::to_string(&result)?)
    } else if command == "cash-floor-bands" {
        let result = au_fpa_pack::cash_floor_bands(&read(config)?)?;
        Ok(serde_json::to_string(&result)?)
    } else {
        Err(USAGE.into())
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let output = match args.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => USAGE.into(),
        [flag] if flag == "--version" => concat!("au-fpa-pack ", env!("CARGO_PKG_VERSION")).into(),
        [command, config, rest @ ..] if command == "cash13" => forecast(config.as_ref(), rest)?,
        [command, config] => single_file(command, config.as_ref())?,
        _ => return Err(USAGE.into()),
    };
    writeln!(io::stdout().lock(), "{output}")?;
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}
