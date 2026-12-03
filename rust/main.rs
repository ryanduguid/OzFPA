#![forbid(unsafe_code)]

use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

const USAGE: &str = "Usage: au-fpa-pack cash13 CONFIG.yaml [--scenarios SCENARIOS.yaml]";

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn scenarios(args: &[std::ffi::OsString]) -> Result<Option<String>, String> {
    match args {
        [] => Ok(None),
        [flag, file] if flag == "--scenarios" => read(file.as_ref()).map(Some),
        _ => Err(USAGE.into()),
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let output = match args.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => USAGE.into(),
        [flag] if flag == "--version" => concat!("au-fpa-pack ", env!("CARGO_PKG_VERSION")).into(),
        [command, config, rest @ ..] if command == "cash13" => {
            let alternatives = scenarios(rest)?;
            let result = au_fpa_pack::cash13(&read(config.as_ref())?, alternatives.as_deref())?;
            serde_json::to_string(&result)?
        }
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
