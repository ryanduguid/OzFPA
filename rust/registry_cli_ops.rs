use std::path::{Path, PathBuf};

use au_fpa_pack::{
    ArchitectureProposal, CompanyWorkspace, Correction, CorrectionOverride,
    DEFAULT_INTAKE_QUESTION_LIMIT, IntakeRecord, MappingRule, SourceRecord,
};
use serde_json::{Value, json};

use super::{
    CONNECTOR_SCAFFOLD,
    args::{Arguments, parse_entrypoint},
    reconcile::scaffold_connector,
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
