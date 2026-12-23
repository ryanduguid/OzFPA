use std::{ffi::OsString, path::Path};

use crate::{Report, USAGE, json, read};

pub(crate) fn supports(command: &str) -> bool {
    matches!(
        command,
        "cash13-workbook"
            | "cash13-decisions"
            | "opening-buffer"
            | "quarter-close"
            | "grant-cash"
            | "project-cash"
    )
}

pub(crate) fn run(command: &str, args: &[OsString]) -> Report {
    match (command, args) {
        ("cash13-workbook", [config, output, rest @ ..]) => {
            let (rest, overwrite) = crate::overwrite(rest);
            let scenarios = crate::option(rest, "--scenarios")?;
            json(au_fpa_pack::cash13_workbook(
                config, output, scenarios, overwrite,
            )?)
        }
        ("cash13-decisions" | "opening-buffer", _) => weekly(command, args),
        ("quarter-close", _) => close(args),
        _ => plans(command, args),
    }
}

fn weekly(command: &str, args: &[OsString]) -> Report {
    let [file, flag, value] = args else {
        return Err(USAGE.into());
    };
    match command {
        "cash13-decisions" if flag == "--scenarios" => json(au_fpa_pack::cash13_decisions(
            &au_fpa_pack::load_cash13_config(&read(file.as_ref())?)?,
            &read(value.as_ref())?,
        )?),
        "opening-buffer" if flag == "--floor" => json(au_fpa_pack::opening_buffer(
            &au_fpa_pack::load_cash13_config(&read(file.as_ref())?)?,
            value.to_str().ok_or(USAGE)?.parse()?,
        )?),
        _ => Err(USAGE.into()),
    }
}

fn close(args: &[OsString]) -> Report {
    match args {
        [file] => json(au_fpa_pack::quarter_close(&read(file.as_ref())?)?),
        [file, flag, output] if flag == "--archive" => json(au_fpa_pack::quarter_archive(
            &read(file.as_ref())?,
            output.as_ref(),
        )?),
        _ => Err(USAGE.into()),
    }
}

fn plans(command: &str, args: &[OsString]) -> Report {
    match (command, args) {
        ("grant-cash", [source, flag, digest, plan, file])
            if flag == "--workpaper-sha256" && plan == "--plan" =>
        {
            json(au_fpa_pack::grant_cash(
                &read(source.as_ref())?,
                digest.to_str().ok_or(USAGE)?,
                &read(file.as_ref())?,
            )?)
        }
        ("project-cash", [dir]) => {
            let pack = Path::new(dir);
            json(au_fpa_pack::project_cash(
                &read(&pack.join("job-to-cash.json"))?,
                &read(&pack.join("cash-assumptions.csv"))?,
            )?)
        }
        _ => Err(USAGE.into()),
    }
}
