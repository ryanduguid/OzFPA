use std::{
    collections::BTreeMap,
    error::Error,
    ffi::OsString,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

use au_fpa_pack::{CompanyWorkspace, MappingRule, SourceRecord};
use serde_json::{Value, json};

use crate::{
    cash13_export_cli::receipt_path,
    python_text::quote,
    workspace_cli::{expand_user, reply, resolved, usage},
};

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

pub(super) fn supports(command: &str) -> bool {
    matches!(
        command,
        "init" | "status" | "source-register" | "source-list" | "mapping-register" | "mapping-list"
    )
}

struct Arguments {
    root: PathBuf,
    overwrite: bool,
    periods: Vec<String>,
    flags: BTreeMap<&'static str, String>,
}

impl Arguments {
    fn take(&mut self, flag: &str) -> String {
        self.flags.remove(flag).unwrap_or_default()
    }
}

fn options(command: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match command {
        "init" => (&[], &["--business-name"]),
        "status" => (&[], &[]),
        "source-register" => (SOURCE_REQUIRED, SOURCE_EXTRA),
        "source-list" => (&[], &["--kind"]),
        "mapping-register" => (MAPPING_REQUIRED, MAPPING_EXTRA),
        "mapping-list" => (&[], &["--source-id", "--status"]),
        _ => unreachable!("validated workspace command"),
    }
}

fn parse(command: &str, items: &[OsString]) -> Result<Arguments, String> {
    let (required, extra) = options(command);
    let mut root = None;
    let mut overwrite = false;
    let mut periods = Vec::new();
    let mut flags = BTreeMap::new();
    let mut positional = false;
    let mut items = items.iter();
    while let Some(arg) = items.next() {
        if !positional && arg == "--" {
            positional = true;
            continue;
        }
        if !positional && let Some(text) = arg.to_str().filter(|text| text.starts_with("--")) {
            let (key, inline) = text
                .split_once('=')
                .map_or((text, None), |(key, value)| (key, Some(value)));
            let mut known = required
                .iter()
                .chain(extra)
                .copied()
                .filter(|name| key.len() > 2 && name.starts_with(key));
            let flag = if required.contains(&key) || extra.contains(&key) {
                required
                    .iter()
                    .chain(extra)
                    .copied()
                    .find(|name| *name == key)
            } else {
                let flag = known.next();
                if let (Some(a), Some(b)) = (flag, known.next()) {
                    return Err(format!("ambiguous option: {key} could match {a}, {b}"));
                }
                flag
            };
            let flag = flag.ok_or_else(|| format!("unrecognized arguments: {text}"))?;
            if flag == "--overwrite" {
                if let Some(inline) = inline {
                    return Err(format!(
                        "argument {flag}: ignored explicit argument {}",
                        quote(inline)
                    ));
                }
                overwrite = true;
                continue;
            }
            let value = inline
                .or_else(|| {
                    items
                        .next()
                        .and_then(|part| part.to_str())
                        .filter(|part| !part.starts_with("--"))
                })
                .ok_or_else(|| format!("argument {flag}: expected one argument"))?;
            let choices = match flag {
                "--kind" => SourceRecord::KINDS,
                "--status" => MappingRule::STATUSES,
                _ => &[],
            };
            if !choices.is_empty() && !choices.contains(&value) {
                let choices = choices
                    .iter()
                    .map(|choice| quote(choice))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "argument {flag}: invalid choice: {} (choose from {choices})",
                    quote(value)
                ));
            }
            if flag == "--period" {
                periods.push(value.into());
            } else {
                flags.insert(flag, value.into());
            }
        } else if root.is_none()
            && (positional || !arg.as_encoded_bytes().starts_with(b"-") || arg == "-")
        {
            root = Some(PathBuf::from(arg));
        } else {
            return Err(format!("unrecognized arguments: {}", arg.to_string_lossy()));
        }
    }
    let missing: Vec<_> = required
        .iter()
        .filter(|&&name| !flags.contains_key(name))
        .copied()
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "the following arguments are required: {}",
            missing.join(", ")
        ));
    }
    Ok(Arguments {
        root: root.unwrap_or_else(|| PathBuf::from(".")),
        overwrite,
        periods,
        flags,
    })
}

fn source_path(memory: &std::path::Path) -> PathBuf {
    memory.join("sources").join("registry.yaml")
}

fn mapping_path(memory: &std::path::Path) -> PathBuf {
    memory.join("mappings").join("registry.yaml")
}

fn transact(
    command: &str,
    workspace: &CompanyWorkspace,
    memory: &std::path::Path,
    mut args: Arguments,
) -> Result<Value, (&'static str, String)> {
    match command {
        "status" => workspace.status().map(|status| {
            let mut data = json!(status);
            data["initialized"] = json!(true);
            data["workspace"] = json!(memory);
            data
        }).map_err(|error| ("invalid_workspace", error)),
        "source-list" => workspace.sources().map(|mut sources| {
            if let Some(kind) = args.flags.get("--kind") {
                sources.retain(|source| source.kind == *kind);
            }
            json!({"sources": sources, "source_count": sources.len(), "registry_path": source_path(memory), "writes_performed": false})
        }).map_err(|error| ("invalid_source_registry", error)),
        "mapping-list" => workspace.mappings().map(|mut mappings| {
            mappings.retain(|mapping| args.flags.get("--source-id").is_none_or(|id| mapping.source_id == *id)
                && args.flags.get("--status").is_none_or(|status| mapping.status == *status));
            json!({"mappings": mappings, "mapping_count": mappings.len(), "registry_path": mapping_path(memory), "writes_performed": false})
        }).map_err(|error| ("invalid_mapping_registry", error)),
        "source-register" => {
            let source = SourceRecord {
                source_id: args.take("--source-id"), kind: args.take("--kind"), location: args.take("--location"),
                entity: args.take("--entity"), currency: args.take("--currency"),
                extraction_method: args.take("--extraction-method"), refreshed_at: args.take("--refreshed-at"),
                notes: args.take("--notes"), periods: args.periods,
            };
            workspace.register_source(source, args.overwrite).map(|(source, count)| {
                json!({"source": source, "source_count": count, "registry_path": source_path(memory)})
            }).map_err(|error| ("invalid_source", error))
        }
        "mapping-register" => {
            let mapping = MappingRule {
                source_id: args.take("--source-id"), source_value: args.take("--source-value"),
                target: args.take("--target"), rationale: args.take("--rationale"),
                status: args.flags.remove("--status").unwrap_or_else(|| "mapped".into()),
            };
            workspace.register_mapping(mapping, args.overwrite).map(|(mapping, count)| {
                json!({"mapping": mapping, "mapping_count": count, "registry_path": mapping_path(memory)})
            }).map_err(|error| ("invalid_mapping", error))
        }
        _ => unreachable!("validated workspace transaction"),
    }
}

fn next_command(command: &str, root: &str) -> String {
    #[cfg(windows)]
    let escaped = root.replace('\'', "''");
    #[cfg(not(windows))]
    let escaped = root.replace('\'', "'\\''");
    format!("au-fpa-pack {command} '{escaped}'")
}

pub(super) fn run(command: &str, items: &[OsString]) -> Result<ExitCode, Box<dyn Error>> {
    if items
        .iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| arg == "--help" || arg == "-h")
    {
        let (required, extra) = options(command);
        writeln!(
            io::stdout().lock(),
            "Usage: au-fpa-pack {command} [ROOT] {}",
            required
                .iter()
                .map(|flag| format!("{flag} VALUE"))
                .chain(extra.iter().map(|flag| {
                    if *flag == "--overwrite" {
                        format!("[{flag}]")
                    } else {
                        format!("[{flag} VALUE]")
                    }
                }))
                .collect::<Vec<_>>()
                .join(" ")
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    let mut args = match parse(command, items) {
        Ok(args) => args,
        Err(error) => return usage(&error),
    };
    let root = resolved(&expand_user(&args.root))?;
    let root_text = receipt_path(&root, &args.root)?;
    let memory = PathBuf::from(&root_text).join(".fpa");
    if command == "init" {
        let name = args.take("--business-name");
        let name = if name.is_empty() {
            root.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Company")
        } else {
            &name
        };
        let result = CompanyWorkspace::initialize(&root, name).map(|result| json!({
            "workspace": memory, "created": result.created, "business_name": result.business_name,
            "next_command": next_command("inspect-data", &root_text),
        })).map_err(|error| ("unexpected_error", error));
        return reply(command, &root_text, result);
    }
    let result = match CompanyWorkspace::open(&root) {
        Err(error) => Err(("invalid_workspace", error.to_string())),
        Ok(Some(workspace)) => transact(command, &workspace, &memory, args),
        Ok(None) if command == "status" => Ok(json!({
            "initialized": false, "workspace": memory,
            "next_command": next_command("init", &root_text),
        })),
        Ok(None) => {
            let activity = match command {
                "source-register" => "registering sources",
                "source-list" => "listing sources",
                "mapping-register" => "registering mappings",
                "mapping-list" => "listing mappings",
                _ => unreachable!("validated workspace command"),
            };
            Err((
                "workspace_not_initialized",
                format!("initialize the company workspace before {activity}"),
            ))
        }
    };
    reply(command, &root_text, result)
}
