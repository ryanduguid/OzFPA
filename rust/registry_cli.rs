use std::{
    collections::BTreeMap,
    error::Error,
    ffi::OsString,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::ExitCode,
};

use au_fpa_pack::{
    AccountColumns, ArchitectureProposal, CompanyEntrypoint, CompanyWorkspace, ConnectorManifest,
    ConnectorScaffold, Correction, CorrectionOverride, DEFAULT_INTAKE_QUESTION_LIMIT, Experiment,
    IntakeRecord, MappingRule, ReconciliationControls, SourceRecord, diagnose_workspace,
    flat_actuals_table, reconcile_account_table,
};
use serde::de::{Deserializer, Error as _, MapAccess, Visitor};
use serde_json::{Value, json, value::RawValue};

use crate::{
    cash13_export_cli::receipt_path,
    python_text::{numeric_text, quote},
    workspace_cli::{expand_user, reply, reply_with_failure_data, resolved, usage},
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

struct Arguments {
    root: PathBuf,
    repeated_values: BTreeMap<&'static str, Vec<String>>,
    flags: BTreeMap<&'static str, String>,
    limit: NonZeroUsize,
    confidence: Option<f64>,
    override_value: Option<f64>,
}

impl Arguments {
    fn take(&mut self, flag: &str) -> String {
        self.flags.remove(flag).unwrap_or_default()
    }

    fn take_many(&mut self, flag: &str) -> Vec<String> {
        self.repeated_values.remove(flag).unwrap_or_default()
    }
}

fn options(command: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match command {
        "init" => (&[], &["--business-name"]),
        "status" | "doctor" => (&[], &[]),
        "intake-next" => (&[], &["--limit"]),
        "intake-record" => (INTAKE_REQUIRED, INTAKE_EXTRA),
        "entrypoint-register" => (ENTRYPOINT_REQUIRED, ENTRYPOINT_EXTRA),
        "entrypoint-list" => (&[], &["--kind"]),
        "correction-record" => (CORRECTION_REQUIRED, CORRECTION_EXTRA),
        "correction-list" | "experiment-list" => (&[], &["--status"]),
        "scorecard-render" => (&[], &[]),
        "context-pack" => (&["--task"], &["--category", "--limit"]),
        CONNECTOR_SCAFFOLD => (
            &[
                "--name",
                "--source-id",
                "--description",
                "--auth-method",
                "--fixture",
            ],
            &["--account-column", "--amount-column", "--overwrite"],
        ),
        CONNECTOR_VALIDATE => (&["--name"], &[]),
        "connector-list" => (&[], &["--source-id"]),
        "onboarding-render" => (&["--proposal-summary"], ONBOARDING_EXTRA),
        "source-register" => (SOURCE_REQUIRED, SOURCE_EXTRA),
        "source-list" => (&[], &["--kind"]),
        "mapping-register" => (MAPPING_REQUIRED, MAPPING_EXTRA),
        "mapping-list" => (&[], &["--source-id", "--status"]),
        RECONCILE => (&["--source-id"], RECONCILE_EXTRA),
        _ => unreachable!("validated workspace command"),
    }
}

fn is_switch(flag: &str) -> bool {
    matches!(flag, "--overwrite" | "--allow-unmapped")
}

fn intake_limit(value: &str) -> Result<Option<NonZeroUsize>, String> {
    let invalid = || format!("argument --limit: invalid int value: {}", quote(value));
    let number = numeric_text(value).ok_or_else(invalid)?;
    let digits = number.strip_prefix(['+', '-']).unwrap_or(&number);
    if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return Err(invalid());
    }
    if number.starts_with('-') || digits.bytes().all(|digit| digit == b'0') {
        return Ok(None);
    }
    // A question round cannot contain more than the question bank.
    Ok(Some(number.parse().unwrap_or(NonZeroUsize::MAX)))
}

fn float_argument(value: &str, flag: &str) -> Result<f64, String> {
    numeric_text(value)
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| format!("argument {flag}: invalid float value: {}", quote(value)))
}

fn parse(command: &str, items: &[OsString]) -> Result<Arguments, String> {
    let (required, extra) = options(command);
    let mut root = None;
    let mut repeated_values = BTreeMap::<_, Vec<String>>::new();
    let mut flags = BTreeMap::new();
    let mut limit = Some(if command == "context-pack" {
        NonZeroUsize::new(8).expect("default context limit is positive")
    } else {
        DEFAULT_INTAKE_QUESTION_LIMIT
    });
    let mut confidence = None;
    let mut override_value = None;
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
            if is_switch(flag) {
                if let Some(inline) = inline {
                    return Err(format!(
                        "argument {flag}: ignored explicit argument {}",
                        quote(inline)
                    ));
                }
                flags.insert(flag, String::new());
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
                "--kind" if matches!(command, "entrypoint-register" | "entrypoint-list") => {
                    CompanyEntrypoint::KINDS
                }
                "--kind" => SourceRecord::KINDS,
                "--status" if matches!(command, "correction-record" | "correction-list") => {
                    Correction::STATUSES
                }
                "--status" if command == "experiment-list" => Experiment::STATUSES,
                "--status" => MappingRule::STATUSES,
                "--source-type" => IntakeRecord::SOURCE_TYPES,
                "--type" => Correction::TYPES,
                "--auth-method" => ConnectorManifest::AUTH_METHODS,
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
            match flag {
                "--period" | "--source" | "--input" | "--output" | "--category" | "--connector"
                | "--model-component" | "--generated-skill" | "--risk" | "--validation-check" => {
                    repeated_values.entry(flag).or_default().push(value.into());
                }
                "--limit" => limit = intake_limit(value)?,
                "--confidence" => confidence = Some(float_argument(value, flag)?),
                "--override-value" => override_value = Some(float_argument(value, flag)?),
                _ => {
                    flags.insert(flag, value.into());
                }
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
        repeated_values,
        limit: limit.ok_or("--limit must be at least 1")?,
        confidence,
        override_value,
        flags,
    })
}

fn source_path(memory: &std::path::Path) -> PathBuf {
    memory.join("sources").join("registry.yaml")
}

fn mapping_path(memory: &std::path::Path) -> PathBuf {
    memory.join("mappings").join("registry.yaml")
}

fn parse_entrypoint(args: &mut Arguments) -> Result<CompanyEntrypoint, String> {
    let command: Value =
        serde_json::from_str(&args.take("--command-json")).map_err(|error| error.to_string())?;
    let command = serde_json::from_value::<Vec<String>>(command)
        .ok()
        .filter(|words| !words.is_empty())
        .ok_or("--command-json must be a non-empty JSON array of strings")?;
    Ok(CompanyEntrypoint {
        name: args.take("--name"),
        kind: args.take("--kind"),
        description: args.take("--description"),
        command,
        working_directory: args
            .flags
            .remove("--working-directory")
            .unwrap_or_else(|| ".".into()),
        inputs: args.take_many("--input"),
        outputs: args.take_many("--output"),
    })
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
        "intake-next" => workspace.intake().map(|intake| {
            let questions = intake.next_questions(args.limit);
            json!({
                "business_name": intake.business_name, "intake_ready": questions.is_empty(),
                "questions": questions, "question_count": questions.len(), "writes_performed": false,
            })
        }).map_err(|error| ("invalid_intake", error)),
        "intake-record" => {
            let input = IntakeRecord {
                key: args.take("--key"), answer: args.take("--answer"),
                source_type: args.take("--source-type"), sources: args.take_many("--source"),
                confidence: args.confidence, topic: args.flags.remove("--topic"),
                question: args.flags.remove("--question"),
            };
            workspace.record_intake(input).map(|intake| {
                let questions = intake.next_questions(DEFAULT_INTAKE_QUESTION_LIMIT);
                json!({
                    "fact": intake.facts.last().expect("recorded intake fact is last"),
                    "intake_ready": questions.is_empty(), "next_question_count": questions.len(),
                    "next_question_topic": questions.first().map(|question| question.topic),
                    "intake_path": memory.join("intake.md"),
                })
            }).map_err(|error| ("invalid_intake_fact", error))
        }
        "entrypoint-register" => parse_entrypoint(&mut args)
            .and_then(|entrypoint| workspace.register_entrypoint(entrypoint, args.flags.contains_key("--overwrite")))
            .map(|(entrypoint, count)| json!({
                "entrypoint": entrypoint, "entrypoint_count": count,
                "registry_path": memory.join("models").join("entrypoints.yaml"),
            })).map_err(|error| ("invalid_entrypoint", error)),
        "entrypoint-list" => workspace.entrypoints().map(|mut entrypoints| {
            if let Some(kind) = args.flags.get("--kind") {
                entrypoints.retain(|entrypoint| entrypoint.kind == *kind);
            }
            json!({
                "entrypoints": entrypoints, "entrypoint_count": entrypoints.len(), "writes_performed": false,
                "registry_path": memory.join("models").join("entrypoints.yaml"),
            })
        }).map_err(|error| ("invalid_entrypoint_registry", error)),
        "correction-record" => record_correction(workspace, memory, args)
            .map_err(|error| ("invalid_correction", error)),
        "correction-list" => workspace.corrections().map(|corrections| {
            let status = args.flags.get("--status");
            let corrections: Vec<_> = corrections.into_iter().filter(|correction| {
                status.is_none_or(|status| correction.status == *status)
            }).map(|correction| json!({
                "slug": correction.slug, "type": correction.kind, "target": correction.target, "status": correction.status,
            })).collect();
            json!({"corrections": corrections, "correction_count": corrections.len(), "writes_performed": false})
        }).map_err(|error| ("invalid_correction", error)),
        "experiment-list" => workspace.experiments().map(|experiments| {
            let status = args.flags.get("--status");
            let experiments: Vec<_> = experiments.into_iter().filter(|experiment| {
                status.is_none_or(|status| experiment.status == *status)
            }).map(|experiment| json!({
                "slug": experiment.slug, "status": experiment.status, "hypothesis": experiment.hypothesis,
                "snapshot": experiment.snapshot, "created": experiment.created,
            })).collect();
            json!({"experiments": experiments, "experiment_count": experiments.len(), "writes_performed": false})
        }).map_err(|error| ("invalid_experiment", error)),
        "scorecard-render" => workspace.render_scorecard().map(|summary| {
            let mut data = json!(summary);
            data["scorecard_path"] = json!(memory.join("scorecard.md"));
            data
        }),
        "context-pack" => {
            let task = args.take("--task");
            let categories = args.take_many("--category");
            workspace.context_pack(&task, &categories, args.limit)
                .map(|pack| json!(pack)).map_err(|error| ("context_pack_failed", error))
        }
        "connector-list" => workspace.connectors().map(|mut connectors| {
            if let Some(source) = args.flags.get("--source-id") {
                connectors.retain(|manifest| manifest.source_id == *source);
            }
            json!({"connectors": connectors, "connector_count": connectors.len(), "writes_performed": false})
        }).map_err(|error| ("invalid_connector_manifest", error)),
        CONNECTOR_SCAFFOLD => scaffold_connector(workspace, memory, &args)
            .map_err(|error| ("connector_scaffold_failed", error)),
        "onboarding-render" => {
            let proposal = ArchitectureProposal {
                summary: args.take("--proposal-summary"),
                connectors: args.take_many("--connector"),
                model_components: args.take_many("--model-component"),
                generated_skills: args.take_many("--generated-skill"),
                validation_checks: args.take_many("--validation-check"),
                risks: args.take_many("--risk"),
            };
            workspace.render_onboarding(&proposal, args.flags.contains_key("--overwrite"))
                .map(|_| json!({
                    "profile_path": memory.join("business-profile.md"),
                    "proposal_path": memory.join("decisions").join("initial-model-architecture.md"),
                }))
                .map_err(|error| ("onboarding_render_failed", error))
        }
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
                notes: args.take("--notes"), periods: args.take_many("--period"),
            };
            workspace.register_source(source, args.flags.contains_key("--overwrite")).map(|(source, count)| {
                json!({"source": source, "source_count": count, "registry_path": source_path(memory)})
            }).map_err(|error| ("invalid_source", error))
        }
        "mapping-register" => {
            let mapping = MappingRule {
                source_id: args.take("--source-id"), source_value: args.take("--source-value"),
                target: args.take("--target"), rationale: args.take("--rationale"),
                status: args.flags.remove("--status").unwrap_or_else(|| "mapped".into()),
            };
            workspace.register_mapping(mapping, args.flags.contains_key("--overwrite")).map(|(mapping, count)| {
                json!({"mapping": mapping, "mapping_count": count, "registry_path": mapping_path(memory)})
            }).map_err(|error| ("invalid_mapping", error))
        }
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

fn expected_totals(input: &str) -> Result<BTreeMap<String, f64>, String> {
    struct ExpectedTotals;

    impl<'de> Visitor<'de> for ExpectedTotals {
        type Value = BTreeMap<String, f64>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON object of finite numeric totals")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut values = BTreeMap::new();
            while let Some((target, amount)) = map.next_entry::<String, Box<RawValue>>()? {
                if values.contains_key(&target) {
                    return Err(A::Error::custom(format!(
                        "duplicate expected account: {target}"
                    )));
                }
                let number = amount.get();
                // Python's JSON decoder treats -0 as an integer zero.
                let number = if number == "-0" { "0" } else { number };
                let amount = number
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .ok_or_else(|| {
                        A::Error::custom(
                            "--expected-json must be a JSON object of finite numeric totals",
                        )
                    })?;
                values.insert(target, amount);
            }
            Ok(values)
        }
    }

    let mut parser = serde_json::Deserializer::from_str(input);
    let totals = parser
        .deserialize_map(ExpectedTotals)
        .map_err(|error| error.to_string())?;
    parser.end().map_err(|error| error.to_string())?;
    Ok(totals)
}

fn tolerances(args: &Arguments) -> Result<ReconciliationControls<'static>, String> {
    let mut controls = ReconciliationControls::default();
    for (flag, destination) in [
        ("--tolerance", &mut controls.tolerance),
        ("--abs-tolerance", &mut controls.abs_tolerance),
    ] {
        if let Some(value) = args.flags.get(flag) {
            *destination = float_argument(value, flag)?;
            if *destination < 0.0 {
                return Err(format!("{flag} must be non-negative"));
            }
        }
    }
    Ok(controls)
}

fn reconcile_source(
    root: &Path,
    root_text: &str,
    workspace: &CompanyWorkspace,
    args: Arguments,
    controls: ReconciliationControls<'_>,
) -> Result<ExitCode, Box<dyn Error>> {
    let value = |key| args.flags.get(key).map(String::as_str);
    let period = value("--period-column").filter(|value| !value.is_empty());
    let allow_unmapped = args.flags.contains_key("--allow-unmapped");
    let result = (|| {
        let failed = |error| ("reconciliation_failed", error);
        let source_id = value("--source-id").unwrap_or_default();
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
        let input = value("--file")
            .filter(|path| !path.is_empty())
            .unwrap_or(&source.location);
        let requested = expand_user(Path::new(input));
        let path = resolved(&root.join(&requested)).map_err(|error| failed(error.to_string()))?;
        let path_text = receipt_path(&path, &requested).map_err(failed)?;
        let mut columns = AccountColumns::default();
        columns.account = value("--account-column").unwrap_or(columns.account);
        columns.amount = value("--amount-column").unwrap_or(columns.amount);
        let expected = value("--expected-json");
        if period.is_some() && expected.is_some() {
            return Err(failed("--period-column takes no --expected-json; reconcile one month's table against its totals".into()));
        }
        let mappings = workspace.mappings().map_err(failed)?;
        let (passed, data) = if let Some(period) = period {
            controls.validate_tolerances().map_err(failed)?;
            let mut data =
                flat_actuals_table(&path, source_id, &mappings, columns, period).map_err(failed)?;
            if allow_unmapped {
                data.passed =
                    data.coverage.duplicates.is_empty() && data.missing_periods.is_empty();
            }
            (data.passed, serde_json::to_value(data))
        } else {
            let expected = expected.map(expected_totals).transpose().map_err(failed)?;
            let mut data = reconcile_account_table(
                &path,
                source_id,
                &mappings,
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
        let mut data = data.map_err(|error| failed(error.to_string()))?;
        data["path"] = json!(path_text);
        Ok((passed, data))
    })();
    match result {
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

fn next_command(command: &str, root: &str) -> String {
    #[cfg(windows)]
    let escaped = root.replace('\'', "''");
    #[cfg(not(windows))]
    let escaped = root.replace('\'', "'\\''");
    format!("au-fpa-pack {command} '{escaped}'")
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

fn validate_connector(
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
                    if is_switch(flag) {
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
    let controls = match tolerances(&args) {
        Ok(controls) => controls,
        Err(error) => return usage(&error),
    };
    let root = resolved(&expand_user(&args.root))?;
    let root_text = receipt_path(&root, &args.root)?;
    let memory = PathBuf::from(&root_text).join(".fpa");
    if command == "doctor" {
        let report = diagnose_workspace(Path::new(&root_text));
        let data = json!(report);
        return if report.healthy {
            reply(command, &root_text, Ok(data))
        } else {
            reply_with_failure_data(
                command,
                &root_text,
                Err((
                    "diagnostic_failure",
                    format!("{} diagnostic check(s) failed", report.error_count),
                )),
                Some(data),
            )
        };
    }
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
    let workspace_path = if matches!(
        command,
        "onboarding-render" | "connector-list" | CONNECTOR_SCAFFOLD | CONNECTOR_VALIDATE
    ) {
        Path::new(&root_text)
    } else {
        &root
    };
    let result = match CompanyWorkspace::open(workspace_path) {
        Err(error) => Err(("invalid_workspace", error.to_string())),
        Ok(Some(workspace)) if command == RECONCILE => {
            return reconcile_source(&root, &root_text, &workspace, args, controls);
        }
        Ok(Some(workspace)) if command == CONNECTOR_VALIDATE => {
            return validate_connector(&workspace, &root_text, &args.flags["--name"]);
        }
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
            };
            Err((
                "workspace_not_initialized",
                format!("initialize the company workspace before {activity}"),
            ))
        }
    };
    reply(command, &root_text, result)
}
