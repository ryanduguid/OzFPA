use std::{
    error::Error,
    ffi::OsString,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

use au_fpa_pack::{verify_output_manifest, write_output_manifest};
use serde_json::json;

pub(crate) fn run(write: bool, args: &[OsString]) -> Result<ExitCode, Box<dyn Error>> {
    let usage = if write {
        "Usage: au-fpa-pack manifest-write DIRECTORY [--unhashed RELATIVE_FILE]..."
    } else {
        "Usage: au-fpa-pack manifest-verify DIRECTORY"
    };
    if matches!(args, [help] if help == "--help" || help == "-h") {
        writeln!(io::stdout().lock(), "{usage}")?;
        return Ok(ExitCode::SUCCESS);
    }
    let [folder, flags @ ..] = args else {
        return Err(usage.into());
    };
    let path = Path::new(folder);
    if write {
        let mut unhashed = Vec::new();
        for pair in flags.chunks(2) {
            match pair {
                [flag, name] if flag == "--unhashed" => unhashed.push(
                    name.to_str()
                        .ok_or("an unhashed filename must be UTF-8")?
                        .into(),
                ),
                _ => return Err(usage.into()),
            }
        }
        let manifest = write_output_manifest(path, &unhashed)?;
        writeln!(io::stdout().lock(), "{}", serde_json::to_string(&manifest)?)?;
        return Ok(ExitCode::SUCCESS);
    }
    if !flags.is_empty() {
        return Err(usage.into());
    }
    let folder = path.to_str().ok_or("the output folder must be UTF-8")?;
    let problems = verify_output_manifest(path)?;
    let status = if problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    };
    let report = json!({"folder": folder, "problems": problems});
    writeln!(
        io::stdout().lock(),
        "{}",
        serde_json::to_string_pretty(&report)?
    )?;
    Ok(status)
}
