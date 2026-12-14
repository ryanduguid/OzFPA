use std::{
    error::Error,
    path::{Path, PathBuf},
    process::ExitCode,
};

use au_fpa_pack::{
    AccountColumns, ArchitectureProposal, CompanyWorkspace, ConnectorScaffold, Correction,
    CorrectionOverride, DEFAULT_INTAKE_QUESTION_LIMIT, IntakeRecord, MappingRule,
    ReconciliationControls, SourceRecord, flat_actuals_table, reconcile_account_table,
};
use serde_json::{Value, json};

use crate::{
    cash13_export_cli::receipt_path,
    workspace_cli::{expand_user, reply, reply_with_failure_data, resolved},
};

use super::{
    CONNECTOR_SCAFFOLD, CONNECTOR_VALIDATE, RECONCILE,
    args::{Arguments, expected_totals, parse_entrypoint},
    next_command,
};

fn source_path(memory: &Path) -> PathBuf {
    memory.join("sources").join("registry.yaml")
}

fn mapping_path(memory: &Path) -> PathBuf {
    memory.join("mappings").join("registry.yaml")
}

fn record_intake(
    workspace: &CompanyWorkspace,
    memory: &Path,
    mut args: Arguments,
) -> Result<Value, (&'static str, String)> {
    let input = IntakeRecord {
        key: args.take("--key"),
        answer: args.take("--answer"),
        source_type: args.take("--source-type"),
        sources: args.take_many("--source"),
        confidence: args.confidence,
        topic: args.flags.remove("--topic"),
        question: args.flags.remove("--question"),
    };
    workspace
        .record_intake(input)
        .map(|intake| {
            let questions = intake.next_questions(DEFAULT_INTAKE_QUESTION_LIMIT);
            json!({
                "fact": intake.facts.last().expect("recorded intake fact is last"),
                "intake_ready": questions.is_empty(), "next_question_count": questions.len(),
                "next_question_topic": questions.first().map(|question| question.topic),
                "intake_path": memory.join("intake.md"),
            })
        })
        .map_err(|error| ("invalid_intake_fact", error))
}

fn transact_intake(
    command: &str,
    workspace: &CompanyWorkspace,
    memory: &Path,
    mut args: Arguments,
) -> Result<Value, (&'static str, String)> {
    match command {
        "status" => workspace
            .status()
            .map(|status| {
                let mut data = json!(status);
                data["initialized"] = json!(true);
                data["workspace"] = json!(memory);
                data
            })
            .map_err(|error| ("invalid_workspace", error)),
        "intake-next" => workspace
            .intake()
            .map(|intake| {
                let questions = intake.next_questions(args.limit);
                json!({
                    "business_name": intake.business_name, "intake_ready": questions.is_empty(),
                    "questions": questions, "question_count": questions.len(), "writes_performed": false,
                })
            })
            .map_err(|error| ("invalid_intake", error)),
        "intake-record" => record_intake(workspace, memory, args),
        "onboarding-render" => {
            let proposal = ArchitectureProposal {
                summary: args.take("--proposal-summary"),
                connectors: args.take_many("--connector"),
                model_components: args.take_many("--model-component"),
                generated_skills: args.take_many("--generated-skill"),
                validation_checks: args.take_many("--validation-check"),
                risks: args.take_many("--risk"),
            };
            workspace
                .render_onboarding(&proposal, args.flags.contains_key("--overwrite"))
                .map(|_| {
                    json!({
                        "profile_path": memory.join("business-profile.md"),
                        "proposal_path": memory.join("decisions").join("initial-model-architecture.md"),
                    })
                })
                .map_err(|error| ("onboarding_render_failed", error))
        }
        _ => unreachable!("validated intake transaction"),
    }
}

fn list_experiments(
    workspace: &CompanyWorkspace,
    args: &Arguments,
) -> Result<Value, (&'static str, String)> {
    workspace
        .experiments()
        .map(|experiments| {
            let status = args.flags.get("--status");
            let experiments: Vec<_> = experiments
                .into_iter()
                .filter(|e| status.is_none_or(|status| e.status == *status))
                .map(|e| {
                    json!({
                        "slug": e.slug, "status": e.status, "hypothesis": e.hypothesis,
                        "snapshot": e.snapshot, "created": e.created,
                    })
                })
                .collect();
            json!({"experiments": experiments, "experiment_count": experiments.len(), "writes_performed": false})
        })
        .map_err(|error| ("invalid_experiment", error))
}

fn transact_records(
    command: &str,
    workspace: &CompanyWorkspace,
    memory: &Path,
    mut args: Arguments,
) -> Result<Value, (&'static str, String)> {
    match command {
        "entrypoint-register" => parse_entrypoint(&mut args)
            .and_then(|entrypoint| {
                workspace.register_entrypoint(entrypoint, args.flags.contains_key("--overwrite"))
            })
            .map(|(entrypoint, count)| {
                json!({
                    "entrypoint": entrypoint, "entrypoint_count": count,
                    "registry_path": memory.join("models").join("entrypoints.yaml"),
                })
            })
            .map_err(|error| ("invalid_entrypoint", error)),
        "entrypoint-list" => workspace
            .entrypoints()
            .map(|mut entrypoints| {
                if let Some(kind) = args.flags.get("--kind") {
                    entrypoints.retain(|entrypoint| entrypoint.kind == *kind);
                }
                json!({
                    "entrypoints": entrypoints, "entrypoint_count": entrypoints.len(), "writes_performed": false,
                    "registry_path": memory.join("models").join("entrypoints.yaml"),
                })
            })
            .map_err(|error| ("invalid_entrypoint_registry", error)),
        "correction-record" => record_correction(workspace, memory, args)
            .map_err(|error| ("invalid_correction", error)),
        "correction-list" => workspace
            .corrections()
            .map(|corrections| {
                let status = args.flags.get("--status");
                let corrections: Vec<_> = corrections
                    .into_iter()
                    .filter(|c| status.is_none_or(|status| c.status == *status))
                    .map(|c| {
                        json!({"slug": c.slug, "type": c.kind, "target": c.target, "status": c.status})
                    })
                    .collect();
                json!({"corrections": corrections, "correction_count": corrections.len(), "writes_performed": false})
            })
            .map_err(|error| ("invalid_correction", error)),
        "experiment-list" => list_experiments(workspace, &args),
        _ => unreachable!("validated records transaction"),
    }
}

fn register_source(
    workspace: &CompanyWorkspace,
    memory: &Path,
    mut args: Arguments,
) -> Result<Value, (&'static str, String)> {
    let source = SourceRecord {
        source_id: args.take("--source-id"),
        kind: args.take("--kind"),
        location: args.take("--location"),
        entity: args.take("--entity"),
        currency: args.take("--currency"),
        extraction_method: args.take("--extraction-method"),
        refreshed_at: args.take("--refreshed-at"),
        notes: args.take("--notes"),
        periods: args.take_many("--period"),
    };
    workspace
        .register_source(source, args.flags.contains_key("--overwrite"))
        .map(|(source, count)| {
            json!({"source": source, "source_count": count, "registry_path": source_path(memory)})
        })
        .map_err(|error| ("invalid_source", error))
}

fn register_mapping(
    workspace: &CompanyWorkspace,
    memory: &Path,
    mut args: Arguments,
) -> Result<Value, (&'static str, String)> {
    let mapping = MappingRule {
        source_id: args.take("--source-id"),
        source_value: args.take("--source-value"),
        target: args.take("--target"),
        rationale: args.take("--rationale"),
        status: args
            .flags
            .remove("--status")
            .unwrap_or_else(|| "mapped".into()),
    };
    workspace
        .register_mapping(mapping, args.flags.contains_key("--overwrite"))
        .map(|(mapping, count)| {
            json!({"mapping": mapping, "mapping_count": count, "registry_path": mapping_path(memory)})
        })
        .map_err(|error| ("invalid_mapping", error))
}

fn transact_registry(
    command: &str,
    workspace: &CompanyWorkspace,
    memory: &Path,
    args: Arguments,
) -> Result<Value, (&'static str, String)> {
    match command {
        "source-list" => workspace
            .sources()
            .map(|mut sources| {
                if let Some(kind) = args.flags.get("--kind") {
                    sources.retain(|source| source.kind == *kind);
                }
                json!({"sources": sources, "source_count": sources.len(), "registry_path": source_path(memory), "writes_performed": false})
            })
            .map_err(|error| ("invalid_source_registry", error)),
        "mapping-list" => workspace
            .mappings()
            .map(|mut mappings| {
                mappings.retain(|mapping| {
                    args.flags
                        .get("--source-id")
                        .is_none_or(|id| mapping.source_id == *id)
                        && args
                            .flags
                            .get("--status")
                            .is_none_or(|status| mapping.status == *status)
                });
                json!({"mappings": mappings, "mapping_count": mappings.len(), "registry_path": mapping_path(memory), "writes_performed": false})
            })
            .map_err(|error| ("invalid_mapping_registry", error)),
        "source-register" => register_source(workspace, memory, args),
        "mapping-register" => register_mapping(workspace, memory, args),
        _ => unreachable!("validated registry transaction"),
    }
}

pub(super) fn transact(
    command: &str,
    workspace: &CompanyWorkspace,
    memory: &Path,
    mut args: Arguments,
) -> Result<Value, (&'static str, String)> {
    match command {
        "status" | "intake-next" | "intake-record" | "onboarding-render" => {
            transact_intake(command, workspace, memory, args)
        }
        "entrypoint-register"
        | "entrypoint-list"
        | "correction-record"
        | "correction-list"
        | "experiment-list" => transact_records(command, workspace, memory, args),
        "source-list" | "mapping-list" | "source-register" | "mapping-register" => {
            transact_registry(command, workspace, memory, args)
        }
        "scorecard-render" => workspace.render_scorecard().map(|summary| {
            let mut data = json!(summary);
            data["scorecard_path"] = json!(memory.join("scorecard.md"));
            data
        }),
        "context-pack" => {
            let task = args.take("--task");
            let categories = args.take_many("--category");
            workspace
                .context_pack(&task, &categories, args.limit)
                .map(|pack| json!(pack))
                .map_err(|error| ("context_pack_failed", error))
        }
        "connector-list" => workspace
            .connectors()
            .map(|mut connectors| {
                if let Some(source) = args.flags.get("--source-id") {
                    connectors.retain(|manifest| manifest.source_id == *source);
                }
                json!({"connectors": connectors, "connector_count": connectors.len(), "writes_performed": false})
            })
            .map_err(|error| ("invalid_connector_manifest", error)),
        CONNECTOR_SCAFFOLD => scaffold_connector(workspace, memory, &args)
            .map_err(|error| ("connector_scaffold_failed", error)),
        _ => unreachable!("validated workspace transaction"),
    }
}

fn record_correction(
    workspace: &CompanyWorkspace,
    memory: &Path,
    mut args: Arguments,
) -> Result<Value, String> {
    let change = match (args.flags.remove("--override-path"), args.override_value) {
        (Some(path), Some(value)) => Some(CorrectionOverride { path, value }),
        (None, None) => None,
        (None, Some(_)) => return Err("override_value requires override_path".into()),
        (Some(_), None) => return Err("override_path requires override_value".into()),
    };
    let correction = Correction {
        slug: args.take("--slug"),
        kind: args.take("--type"),
        target: args.take("--target"),
        status: args
            .flags
            .remove("--status")
            .unwrap_or_else(|| "open".into()),
        date: args.take("--date"),
        change,
        notes: args.take("--notes"),
    };
    workspace.record_correction(&correction)?;
    Ok(json!({
        "slug": correction.slug, "type": correction.kind, "target": correction.target, "status": correction.status,
        "date": correction.date, "override": correction.change, "corrections_dir": memory.join("corrections"),
    }))
}

fn run_reconciliation(
    path: &Path,
    source_id: &str,
    mappings: &[MappingRule],
    columns: AccountColumns<'_>,
    controls: ReconciliationControls<'_>,
    mode: (Option<&str>, Option<&str>, bool),
) -> Result<(bool, Value), (&'static str, String)> {
    let (period, expected, allow_unmapped) = mode;
    let failed = |error| ("reconciliation_failed", error);
    let (passed, data) = if let Some(period) = period {
        controls.validate_tolerances().map_err(failed)?;
        let mut data =
            flat_actuals_table(path, source_id, mappings, columns, period).map_err(failed)?;
        if allow_unmapped {
            data.passed = data.coverage.duplicates.is_empty() && data.missing_periods.is_empty();
        }
        (data.passed, serde_json::to_value(data))
    } else {
        let expected = expected.map(expected_totals).transpose().map_err(failed)?;
        let mut data = reconcile_account_table(
            path,
            source_id,
            mappings,
            columns,
            ReconciliationControls {
                expected: expected.as_ref(),
                ..controls
            },
        )
        .map_err(failed)?;
        if allow_unmapped && data.coverage.duplicates.is_empty() {
            data.passed = data.variances.values().all(|line| line.within_tolerance);
        }
        data.passed &= data.expected_provided;
        (data.passed, serde_json::to_value(data))
    };
    Ok((passed, data.map_err(|error| failed(error.to_string()))?))
}

fn resolve_reconcile_path(
    root: &Path,
    workspace: &CompanyWorkspace,
    source_id: &str,
    file_override: Option<&str>,
) -> Result<(PathBuf, String), (&'static str, String)> {
    let failed = |error| ("reconciliation_failed", error);
    let source = workspace
        .sources()
        .map_err(failed)?
        .into_iter()
        .find(|record| record.source_id == source_id)
        .ok_or_else(|| {
            (
                "source_not_found",
                format!("source is not registered: {source_id}"),
            )
        })?;
    let requested = expand_user(Path::new(
        file_override
            .filter(|path| !path.is_empty())
            .unwrap_or(&source.location),
    ));
    let path = resolved(&root.join(&requested)).map_err(|error| failed(error.to_string()))?;
    let path_text = receipt_path(&path, &requested).map_err(failed)?;
    Ok((path, path_text))
}

fn reconcile_source_inner(
    root: &Path,
    workspace: &CompanyWorkspace,
    args: &Arguments,
    controls: ReconciliationControls<'_>,
    period: Option<&str>,
) -> Result<(bool, Value), (&'static str, String)> {
    let value = |key| args.flags.get(key).map(String::as_str);
    let failed = |error| ("reconciliation_failed", error);
    let source_id = value("--source-id").unwrap_or_default();
    let (path, path_text) = resolve_reconcile_path(root, workspace, source_id, value("--file"))?;
    let defaults = AccountColumns::default();
    let columns = AccountColumns {
        account: value("--account-column").unwrap_or(defaults.account),
        amount: value("--amount-column").unwrap_or(defaults.amount),
    };
    let expected = value("--expected-json");
    if period.is_some() && expected.is_some() {
        return Err(failed(
            "--period-column takes no --expected-json; reconcile one month's table against its totals"
                .into(),
        ));
    }
    let mappings = workspace.mappings().map_err(failed)?;
    let (passed, mut data) = run_reconciliation(
        &path,
        source_id,
        &mappings,
        columns,
        controls,
        (
            period,
            expected,
            args.flags.contains_key("--allow-unmapped"),
        ),
    )?;
    data["path"] = json!(path_text);
    Ok((passed, data))
}

pub(super) fn reconcile_source(
    root: &Path,
    root_text: &str,
    workspace: &CompanyWorkspace,
    args: Arguments,
    controls: ReconciliationControls<'_>,
) -> Result<ExitCode, Box<dyn Error>> {
    let period = args
        .flags
        .get("--period-column")
        .map(String::as_str)
        .filter(|value| !value.is_empty());
    match reconcile_source_inner(root, workspace, &args, controls, period) {
        Ok((true, data)) => reply(RECONCILE, root_text, Ok(data)),
        Ok((false, data)) => {
            let message = if period.is_some() {
                "flat table contains duplicate account months, unmapped accounts or missing months"
            } else {
                "source lacks expected totals or contains duplicates, unmapped values, or out-of-tolerance totals"
            };
            reply_with_failure_data(
                RECONCILE,
                root_text,
                Err(("reconciliation_failed", message.into())),
                Some(data),
            )
        }
        Err(error) => reply(RECONCILE, root_text, Err(error)),
    }
}

fn scaffold_connector(
    workspace: &CompanyWorkspace,
    memory: &Path,
    args: &Arguments,
) -> Result<Value, String> {
    let root = memory.parent().expect("workspace root");
    let fixture = expand_user(Path::new(&args.flags["--fixture"]));
    let path = resolved(&root.join(&fixture)).map_err(|error| error.to_string())?;
    let display = receipt_path(&path, &fixture)?;
    let defaults = AccountColumns::default();
    let name = &args.flags["--name"];
    let result = workspace.scaffold_connector(ConnectorScaffold {
        name,
        source_id: &args.flags["--source-id"],
        description: &args.flags["--description"],
        auth_method: &args.flags["--auth-method"],
        fixture: &path,
        columns: AccountColumns {
            account: args
                .flags
                .get("--account-column")
                .map_or(defaults.account, String::as_str),
            amount: args
                .flags
                .get("--amount-column")
                .map_or(defaults.amount, String::as_str),
        },
        overwrite: args.flags.contains_key("--overwrite"),
    })?;
    let mut data = serde_json::to_value(result).map_err(|error| error.to_string())?;
    data["bundle_path"] = json!(root.join("connectors").join("generated").join(name));
    data["fixture_reconciliation"]["path"] = json!(display);
    data["next_command"] = json!(format!(
        "{} --name {name}",
        next_command(CONNECTOR_VALIDATE, &root.to_string_lossy())
    ));
    Ok(data)
}

pub(super) fn validate_connector(
    workspace: &CompanyWorkspace,
    root: &str,
    name: &str,
) -> Result<ExitCode, Box<dyn Error>> {
    let failure = |error| ("connector_validation_failed", error);
    let result = workspace.validate_connector(name).and_then(|result| {
        let passed = result.passed;
        let path = receipt_path(&result.reconciliation.path, Path::new(root))?;
        let mut data = serde_json::to_value(result).map_err(|error| error.to_string())?;
        data["reconciliation"]["path"] = json!(path);
        Ok((passed, data))
    });
    match result {
        Ok((true, data)) => reply(CONNECTOR_VALIDATE, root, Ok(data)),
        Ok((false, data)) => reply_with_failure_data(
            CONNECTOR_VALIDATE,
            root,
            Err(failure(
                "connector fixture output failed reconciliation".into(),
            )),
            Some(data),
        ),
        Err(error) => reply(CONNECTOR_VALIDATE, root, Err(failure(error))),
    }
}
