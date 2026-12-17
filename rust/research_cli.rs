use std::{
    error::Error,
    ffi::{OsStr, OsString},
    fs,
    path::Path,
};

use au_fpa_pack::{CompanyWorkspace, evaluate_challenger, saved_record};
use serde::de::DeserializeOwned;

use crate::{Report, json};

const COMMANDS: &[(&str, &str)] = &[
    ("experiment-record", "ROOT EXPERIMENT.yaml [--overwrite]"),
    ("research-objective", "ROOT [--replace FILE]"),
    ("research-evaluate", "ROOT EVIDENCE.yaml"),
    ("research-epoch-list", "ROOT"),
    ("research-epoch-record", "ROOT EPOCH.yaml [--overwrite]"),
    ("model-registry", "ROOT"),
    ("model-register", "ROOT VERSION.yaml"),
    ("model-promote", "ROOT EPOCH_ID APPROVAL.yaml"),
];

pub(crate) fn supports(command: &str) -> bool {
    COMMANDS.iter().any(|&(name, _)| name == command)
}

fn document<T: DeserializeOwned>(file: &OsStr) -> Result<T, Box<dyn Error>> {
    let path = Path::new(file);
    let contents =
        fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    saved_record(&contents).map_err(|error| format!("{}: {error}", path.display()).into())
}

fn record(
    command: &str,
    workspace: &CompanyWorkspace,
    file: &OsStr,
    rest: &[OsString],
    usage: &dyn Fn() -> String,
) -> Report {
    let overwrite = match rest {
        [] => false,
        [flag] if flag == "--overwrite" => true,
        _ => return Err(usage().into()),
    };
    if command == "experiment-record" {
        let path = workspace.record_experiment(&document(file)?, overwrite)?;
        return json(path.to_string_lossy());
    }
    let epoch = document(file)?;
    workspace.record_research_epoch(&epoch, overwrite)?;
    json(epoch)
}

fn objective(
    command: &str,
    workspace: &CompanyWorkspace,
    args: &[OsString],
    usage: &dyn Fn() -> String,
) -> Report {
    match (command, args) {
        ("research-objective", []) => json(workspace.research_objective()?),
        ("research-objective", [flag, file]) if flag == "--replace" => {
            let objective = document(file)?;
            workspace.replace_research_objective(&objective)?;
            json(objective)
        }
        ("research-evaluate", [file]) => json(evaluate_challenger(
            &workspace.research_objective()?,
            document(file)?,
        )?),
        _ => Err(usage().into()),
    }
}

fn model(
    command: &str,
    workspace: &CompanyWorkspace,
    args: &[OsString],
    usage: &dyn Fn() -> String,
) -> Report {
    match (command, args) {
        ("model-registry", []) => json(workspace.model_registry()?),
        ("model-register", [file]) => json(workspace.register_model(document(file)?)?),
        ("model-promote", [epoch, file]) => {
            let epoch = epoch.to_str().ok_or("invalid epoch_id")?;
            json(workspace.promote_model(epoch, document(file)?)?)
        }
        _ => Err(usage().into()),
    }
}

pub(crate) fn run(command: &str, args: &[OsString]) -> Report {
    let &(_, syntax) = COMMANDS
        .iter()
        .find(|&&(name, _)| name == command)
        .expect("known command");
    let usage = || format!("Usage: au-fpa-pack {command} {syntax}");
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        return Ok(usage());
    }
    let [root, args @ ..] = args else {
        return Err(usage().into());
    };
    let workspace = CompanyWorkspace::open(Path::new(root))?.ok_or_else(|| {
        format!(
            "missing workspace: {}",
            Path::new(root).join(".fpa").display()
        )
    })?;
    match (command, args) {
        ("research-objective" | "research-evaluate", _) => {
            objective(command, &workspace, args, &usage)
        }
        ("research-epoch-list", []) => json(workspace.research_epochs()?),
        ("experiment-record" | "research-epoch-record", [file, rest @ ..]) => {
            record(command, &workspace, file, rest, &usage)
        }
        _ => model(command, &workspace, args, &usage),
    }
}
