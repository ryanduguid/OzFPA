use std::{
    error::Error,
    ffi::{OsStr, OsString},
    fs,
    path::Path,
};

use au_fpa_pack::{CompanyWorkspace, evaluate_challenger, saved_record};
use serde::de::DeserializeOwned;

const COMMANDS: &[(&str, &str)] = &[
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

fn record_epoch(
    workspace: &CompanyWorkspace,
    file: &OsString,
    rest: &[OsString],
    usage: &dyn Fn() -> String,
) -> Result<String, Box<dyn Error>> {
    let overwrite = match rest {
        [] => false,
        [flag] if flag == "--overwrite" => true,
        _ => return Err(usage().into()),
    };
    let epoch = document(file)?;
    workspace.record_research_epoch(&epoch, overwrite)?;
    Ok(serde_json::to_string(&epoch)?)
}

pub(crate) fn run(command: &str, args: &[OsString]) -> Result<String, Box<dyn Error>> {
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
    Ok(match (command, args) {
        ("research-objective", []) => serde_json::to_string(&workspace.research_objective()?)?,
        ("research-objective", [flag, file]) if flag == "--replace" => {
            let objective = document(file)?;
            workspace.replace_research_objective(&objective)?;
            serde_json::to_string(&objective)?
        }
        ("research-evaluate", [file]) => {
            let evaluated = evaluate_challenger(&workspace.research_objective()?, document(file)?)?;
            serde_json::to_string(&evaluated)?
        }
        ("research-epoch-list", []) => serde_json::to_string(&workspace.research_epochs()?)?,
        ("research-epoch-record", [file, rest @ ..]) => {
            record_epoch(&workspace, file, rest, &usage)?
        }
        ("model-registry", []) => serde_json::to_string(&workspace.model_registry()?)?,
        ("model-register", [file]) => {
            serde_json::to_string(&workspace.register_model(document(file)?)?)?
        }
        ("model-promote", [epoch, file]) => {
            let epoch = epoch.to_str().ok_or("invalid epoch_id")?;
            serde_json::to_string(&workspace.promote_model(epoch, document(file)?)?)?
        }
        _ => return Err(usage().into()),
    })
}
