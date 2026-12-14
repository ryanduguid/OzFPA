use std::{
    error::Error,
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use au_fpa_pack::{CompanyWorkspace, diagnose_workspace};
use serde_json::json;

use crate::{
    cash13_export_cli::receipt_path,
    workspace_cli::{expand_user, reply, reply_with_failure_data, resolved, usage},
};

#[path = "registry_cli_args.rs"]
mod args;
#[path = "registry_cli_ops.rs"]
mod ops;
#[path = "registry_cli_reconcile.rs"]
mod reconcile;

use args::{is_switch, options, parse, tolerances};
use ops::transact;
use reconcile::{reconcile_source, validate_connector};

const SOURCE_REQUIRED: &[&str] = &[
    "--source-id",
    "--kind",
    "--location",
    "--entity",
    "--currency",
    "--extraction-method",
];
const SOURCE_EXTRA: &[&str] = &["--period", "--refreshed-at", "--notes", "--overwrite"];
const MAPPING_REQUIRED: &[&str] = &["--source-id", "--source-value"];
const MAPPING_EXTRA: &[&str] = &["--target", "--status", "--rationale", "--overwrite"];
const INTAKE_REQUIRED: &[&str] = &["--key", "--answer", "--source-type"];
const INTAKE_EXTRA: &[&str] = &["--source", "--confidence", "--topic", "--question"];
const ENTRYPOINT_REQUIRED: &[&str] = &["--name", "--kind", "--description", "--command-json"];
const ENTRYPOINT_EXTRA: &[&str] = &["--working-directory", "--input", "--output", "--overwrite"];
const CORRECTION_REQUIRED: &[&str] = &["--slug", "--type", "--target", "--date"];
const CORRECTION_EXTRA: &[&str] = &["--status", "--notes", "--override-path", "--override-value"];
const CONNECTOR_SCAFFOLD: &str = "connector-scaffold";
const CONNECTOR_VALIDATE: &str = "connector-validate";
const ONBOARDING_EXTRA: &[&str] = &[
    "--overwrite",
    "--connector",
    "--model-component",
    "--generated-skill",
    "--risk",
    "--validation-check",
];
const RECONCILE: &str = "reconcile-source";
const RECONCILE_EXTRA: &[&str] = &[
    "--file",
    "--account-column",
    "--amount-column",
    "--expected-json",
    "--tolerance",
    "--abs-tolerance",
    "--allow-unmapped",
    "--period-column",
];

pub(super) fn supports(command: &str) -> bool {
    matches!(
        command,
        "init"
            | "status"
            | "intake-next"
            | "intake-record"
            | "entrypoint-register"
            | "entrypoint-list"
            | "correction-record"
            | "correction-list"
            | "experiment-list"
            | "scorecard-render"
            | "context-pack"
            | "doctor"
            | "onboarding-render"
            | "connector-list"
            | CONNECTOR_SCAFFOLD
            | CONNECTOR_VALIDATE
            | "source-register"
            | "source-list"
            | "mapping-register"
            | "mapping-list"
            | RECONCILE
    )
}

fn next_command(command: &str, root: &str) -> String {
    #[cfg(windows)]
    let escaped = root.replace('\'', "''");
    #[cfg(not(windows))]
    let escaped = root.replace('\'', "'\\''");
    format!("au-fpa-pack {command} '{escaped}'")
}

fn print_help(command: &str) -> Result<ExitCode, Box<dyn Error>> {
    let (required, extra) = options(command);
    writeln!(
        io::stdout().lock(),
        "Usage: au-fpa-pack {command} [ROOT] {}",
        required
            .iter()
            .map(|flag| format!("{flag} VALUE"))
            .chain(extra.iter().map(|flag| {
                if is_switch(flag) {
                    format!("[{flag}]")
                } else {
                    format!("[{flag} VALUE]")
                }
            }))
            .collect::<Vec<_>>()
            .join(" ")
    )?;
    Ok(ExitCode::SUCCESS)
}

fn run_doctor(command: &str, root_text: &str) -> Result<ExitCode, Box<dyn Error>> {
    let report = diagnose_workspace(Path::new(root_text));
    let data = json!(report);
    if report.healthy {
        reply(command, root_text, Ok(data))
    } else {
        reply_with_failure_data(
            command,
            root_text,
            Err((
                "diagnostic_failure",
                format!("{} diagnostic check(s) failed", report.error_count),
            )),
            Some(data),
        )
    }
}

fn run_init(
    command: &str,
    root: &Path,
    root_text: &str,
    memory: &Path,
    mut args: args::Arguments,
) -> Result<ExitCode, Box<dyn Error>> {
    let name = args.take("--business-name");
    let name = if name.is_empty() {
        root.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Company")
    } else {
        &name
    };
    let result = CompanyWorkspace::initialize(root, name)
        .map(|result| {
            json!({
                "workspace": memory, "created": result.created, "business_name": result.business_name,
                "next_command": next_command("inspect-data", root_text),
            })
        })
        .map_err(|error| ("unexpected_error", error));
    reply(command, root_text, result)
}

fn uninitialized_activity(command: &str) -> &'static str {
    match command {
        "source-register" => "registering sources",
        "source-list" => "listing sources",
        "mapping-register" => "registering mappings",
        "mapping-list" => "listing mappings",
        "intake-next" => "requesting intake questions",
        "intake-record" => "recording intake facts",
        "entrypoint-register" => "registering entrypoints",
        "entrypoint-list" => "listing entrypoints",
        "correction-record" => "recording corrections",
        "correction-list" => "listing corrections",
        "experiment-list" => "listing experiments",
        "scorecard-render" => "rendering scorecard",
        "context-pack" => "building a context pack",
        "connector-list" => "listing connectors",
        CONNECTOR_SCAFFOLD => "scaffolding connectors",
        CONNECTOR_VALIDATE => "validating connectors",
        "onboarding-render" => "rendering onboarding outputs",
        RECONCILE => "reconciling sources",
        _ => unreachable!("validated workspace command"),
    }
}

fn run_workspace(
    command: &str,
    root: &Path,
    root_text: &str,
    memory: &Path,
    args: args::Arguments,
    controls: au_fpa_pack::ReconciliationControls<'_>,
) -> Result<ExitCode, Box<dyn Error>> {
    let workspace_path = if matches!(
        command,
        "onboarding-render" | "connector-list" | CONNECTOR_SCAFFOLD | CONNECTOR_VALIDATE
    ) {
        Path::new(root_text)
    } else {
        root
    };
    let result = match CompanyWorkspace::open(workspace_path) {
        Err(error) => Err(("invalid_workspace", error.to_string())),
        Ok(Some(workspace)) if command == RECONCILE => {
            return reconcile_source(root, root_text, &workspace, args, controls);
        }
        Ok(Some(workspace)) if command == CONNECTOR_VALIDATE => {
            return validate_connector(&workspace, root_text, &args.flags["--name"]);
        }
        Ok(Some(workspace)) => transact(command, &workspace, memory, args),
        Ok(None) if command == "status" => Ok(json!({
            "initialized": false, "workspace": memory,
            "next_command": next_command("init", root_text),
        })),
        Ok(None) => Err((
            "workspace_not_initialized",
            format!(
                "initialize the company workspace before {}",
                uninitialized_activity(command)
            ),
        )),
    };
    reply(command, root_text, result)
}

pub(super) fn run(command: &str, items: &[OsString]) -> Result<ExitCode, Box<dyn Error>> {
    if items
        .iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| arg == "--help" || arg == "-h")
    {
        return print_help(command);
    }
    let args = match parse(command, items) {
        Ok(args) => args,
        Err(error) => return usage(&error),
    };
    let controls = match tolerances(&args) {
        Ok(controls) => controls,
        Err(error) => return usage(&error),
    };
    let root = resolved(&expand_user(&args.root))?;
    let root_text = receipt_path(&root, &args.root)?;
    let memory = PathBuf::from(&root_text).join(".fpa");
    if command == "doctor" {
        return run_doctor(command, &root_text);
    }
    if command == "init" {
        return run_init(command, &root, &root_text, &memory, args);
    }
    run_workspace(command, &root, &root_text, &memory, args, controls)
}
