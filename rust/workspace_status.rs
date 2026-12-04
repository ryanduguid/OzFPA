use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};

use crate::{
    inputs::space,
    lineage_registry::{check_source_id, parse_optional, version_one},
    workspace_admin::{CompanyWorkspace, DIRECTORIES, MEMORY, print_error},
    workspace_storage::{self as storage},
};

/// Counts and readiness of an initialised company workspace.
#[derive(Debug, Serialize)]
pub struct WorkspaceStatus {
    pub business_name: String,
    pub intake_ready: bool,
    pub fact_count: usize,
    pub facts_by_status: BTreeMap<String, usize>,
    pub next_question_count: usize,
    pub next_question_topic: Option<&'static str>,
    pub business_profile_exists: bool,
    pub architecture_proposal_exists: bool,
    pub champion: Option<String>,
    pub challenger_count: usize,
    pub promotion_count: usize,
    pub entrypoint_count: usize,
    pub entrypoints: Vec<String>,
    pub source_count: usize,
    pub mapping_count: usize,
    pub connector_count: usize,
    pub connectors: Vec<String>,
    pub artifact_counts: BTreeMap<&'static str, usize>,
}

fn company() -> String {
    "Company".into()
}

#[derive(Deserialize)]
pub(crate) struct Intake {
    #[serde(default = "company")]
    pub(crate) business_name: String,
    #[serde(default)]
    facts: Vec<Fact>,
    #[serde(default = "version_one", rename = "schema_version")]
    _version: i64,
}

impl Default for Intake {
    fn default() -> Self {
        Self {
            business_name: company(),
            facts: Vec::new(),
            _version: 1,
        }
    }
}

#[derive(Deserialize)]
struct Fact {
    key: String,
    status: String,
    confidence: f64,
    #[serde(rename = "topic")]
    _topic: String,
    #[serde(rename = "question")]
    _question: String,
    #[serde(rename = "answer")]
    _answer: String,
    source_type: String,
    #[serde(default, rename = "sources")]
    _sources: Vec<String>,
    #[serde(default, rename = "alternatives")]
    _alternatives: Vec<String>,
}

const QUESTION_TOPICS: &[(&str, &[&str])] = &[
    (
        "business",
        &["business_model", "revenue_model", "customer_channels"],
    ),
    (
        "cash_cycle",
        &["collections", "supplier_payments", "seasonality"],
    ),
    (
        "finance_structure",
        &["entities", "financing", "data_sources"],
    ),
    ("planning", &["planning_cadence", "cfo_priorities"]),
];

pub(crate) fn intake(root: &Path, memory: &Dir) -> Result<Intake, String> {
    let path = root.join(MEMORY).join("intake.md");
    let contents = storage::read(memory, &[], "intake.md")
        .map_err(print_error)?
        .ok_or_else(|| format!("intake not found: {}", path.display()))?;
    let mut lines = contents.lines();
    if lines
        .next()
        .is_none_or(|line| line.trim_end_matches(space) != "---")
    {
        return Ok(Intake::default());
    }
    let mut yaml = String::new();
    for line in lines {
        if line.trim_end_matches(space) == "---" {
            let intake = parse_optional::<Intake>(&yaml)
                .map_err(|error| format!("invalid intake {}: {error}", path.display()))?;
            for fact in &intake.facts {
                if !matches!(fact.status.as_str(), "confirmed" | "inferred" | "conflict")
                    || !(0.0..=1.0).contains(&fact.confidence)
                    || !matches!(
                        fact.source_type.as_str(),
                        "user" | "local_file" | "external" | "inference"
                    )
                {
                    return Err(format!("invalid intake fact: {}", fact.key));
                }
            }
            return Ok(intake);
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    Err(format!(
        "invalid intake {}: missing closing frontmatter delimiter",
        path.display()
    ))
}

#[derive(Default, Deserialize)]
struct Models {
    #[serde(default = "version_one", rename = "schema_version")]
    _version: i64,
    champion: Option<Model>,
    #[serde(default)]
    challengers: Vec<Model>,
    #[serde(default)]
    retired: Vec<Model>,
    #[serde(default)]
    promotions: Vec<Promotion>,
}

#[derive(Deserialize)]
struct Model {
    model_id: String,
    #[serde(rename = "created")]
    _created: String,
    #[serde(rename = "artifact")]
    _artifact: String,
    #[serde(rename = "source_epoch")]
    _source_epoch: Option<String>,
    #[serde(default, rename = "description")]
    _description: String,
}

#[derive(Deserialize)]
struct Promotion {
    #[serde(rename = "from_model")]
    _from: String,
    #[serde(rename = "to_model")]
    _to: String,
    #[serde(rename = "epoch_id")]
    _epoch: String,
    #[serde(rename = "approved_by")]
    _approved_by: String,
    #[serde(rename = "approved_at")]
    _approved_at: String,
    #[serde(default, rename = "notes")]
    _notes: String,
}

#[derive(Default, Deserialize)]
struct Entrypoints {
    #[serde(default = "version_one", rename = "schema_version")]
    _version: i64,
    #[serde(default)]
    entrypoints: Vec<Entrypoint>,
}

#[derive(Deserialize)]
struct Entrypoint {
    name: String,
    kind: String,
    description: String,
    command: Vec<String>,
    working_directory: Option<String>,
    #[serde(default)]
    inputs: Vec<String>,
    #[serde(default)]
    outputs: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connector {
    #[serde(default = "connector_version")]
    schema_version: i64,
    name: String,
    source_id: String,
    description: String,
    auth_method: String,
    source_account_column: String,
    source_amount_column: String,
    fixture_path: String,
    fixture_adapter: Option<String>,
    expected_totals: BTreeMap<String, f64>,
}

const fn connector_version() -> i64 {
    2
}

fn blank(text: &str) -> bool {
    text.trim_matches(space).is_empty()
}

fn relative(text: &str) -> bool {
    let text = text.trim_matches(space);
    !text.is_empty() && !text.starts_with('/') && !text.split('/').any(|part| part == "..")
}

fn list_connectors(root: &Dir) -> Result<Vec<String>, String> {
    let folder = match storage::folder(root, &["connectors", "generated"], false) {
        Ok(folder) => folder,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(print_error(error)),
    };
    let mut names = Vec::new();
    for entry in folder.entries().map_err(print_error)? {
        let entry = entry.map_err(print_error)?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "connector name must be UTF-8")?;
        if name.starts_with('.') || !entry.file_type().map_err(print_error)?.is_dir() {
            continue;
        }
        let contents = storage::read(&folder, &[&name], "connector.yaml")
            .map_err(print_error)?
            .ok_or_else(|| format!("connector manifest not found: {name}/connector.yaml"))?;
        let item: Connector = yaml_serde::from_str(&contents).map_err(|error| error.to_string())?;
        if item.schema_version != 2
            || item.name != name
            || check_source_id(&item.name).is_err()
            || check_source_id(&item.source_id).is_err()
            || blank(&item.description)
            || blank(&item.source_account_column)
            || blank(&item.source_amount_column)
            || item.source_amount_column.trim_matches(space)
                == item.source_account_column.trim_matches(space)
            || !matches!(
                item.auth_method.as_str(),
                "none" | "host_environment" | "mcp"
            )
            || !relative(&item.fixture_path)
            || item
                .fixture_adapter
                .as_deref()
                .is_some_and(|value| value != "account-amount-csv")
            || item.expected_totals.is_empty()
            || item
                .expected_totals
                .iter()
                .any(|(key, amount)| blank(key) || !amount.is_finite())
        {
            return Err(format!("invalid connector manifest: {name}/connector.yaml"));
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

fn artifact_counts(memory: &Dir) -> io::Result<BTreeMap<&'static str, usize>> {
    let mut counts = BTreeMap::new();
    for &category in DIRECTORIES {
        let folder = match storage::folder(memory, &[category], false) {
            Ok(folder) => folder,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        };
        let mut count = 0;
        for entry in folder.entries()? {
            let entry = entry?;
            count += usize::from(entry.file_type()?.is_file());
        }
        counts.insert(category, count);
    }
    Ok(counts)
}

pub(crate) fn status(workspace: &CompanyWorkspace) -> Result<WorkspaceStatus, String> {
    let (root, storage) = workspace.paths();
    let memory = &storage.memory;
    let intake = intake(root, memory)?;
    let models = storage::read(memory, &["models"], "registry.yaml").map_err(print_error)?;
    let models = parse_optional::<Models>(models.as_deref().unwrap_or(""))?;
    let mut ids = BTreeSet::new();
    for model in models
        .champion
        .iter()
        .chain(&models.challengers)
        .chain(&models.retired)
    {
        if !ids.insert(&model.model_id) {
            return Err(format!("model ids must be unique: {}", model.model_id));
        }
    }
    let entrypoints =
        storage::read(memory, &["models"], "entrypoints.yaml").map_err(print_error)?;
    let entrypoints = parse_optional::<Entrypoints>(entrypoints.as_deref().unwrap_or(""))?;
    let mut names = Vec::new();
    for item in entrypoints.entrypoints {
        check_source_id(&item.name)?;
        if !matches!(
            item.kind.as_str(),
            "forecast" | "close" | "cash" | "research" | "report" | "connector" | "custom"
        ) || blank(&item.description)
            || item.command.is_empty()
            || item.command.iter().any(|arg| blank(arg))
            || item
                .working_directory
                .as_deref()
                .is_some_and(|dir| !relative(dir))
            || item
                .inputs
                .iter()
                .chain(&item.outputs)
                .any(|path| !relative(path))
        {
            return Err(format!("invalid entrypoint: {}", item.name));
        }
        names.push(item.name);
    }
    let source_count = workspace.sources()?.len();
    let mapping_count = workspace.mappings()?.len();
    let connectors = list_connectors(&storage.root)?;
    let facts: BTreeMap<_, _> = intake
        .facts
        .iter()
        .map(|fact| (fact.key.as_str(), fact))
        .collect();
    let next = QUESTION_TOPICS.iter().find_map(|(topic, keys)| {
        let pending = keys
            .iter()
            .filter(|&&key| {
                !facts.get(key).is_some_and(|fact| {
                    fact.status != "conflict"
                        && (fact.status == "confirmed" || fact.confidence >= 0.7)
                })
            })
            .count();
        (pending > 0).then_some((*topic, pending))
    });
    let mut facts_by_status = BTreeMap::new();
    for fact in &intake.facts {
        *facts_by_status.entry(fact.status.clone()).or_default() += 1;
    }
    Ok(WorkspaceStatus {
        business_name: intake.business_name,
        intake_ready: next.is_none(),
        fact_count: intake.facts.len(),
        facts_by_status,
        next_question_count: next.map_or(0, |(_, count)| count),
        next_question_topic: next.map(|(topic, _)| topic),
        business_profile_exists: storage::has_file(memory, &[], "business-profile.md")
            .map_err(print_error)?,
        architecture_proposal_exists: storage::has_file(
            memory,
            &["decisions"],
            "initial-model-architecture.md",
        )
        .map_err(print_error)?,
        champion: models.champion.map(|model| model.model_id),
        challenger_count: models.challengers.len(),
        promotion_count: models.promotions.len(),
        entrypoint_count: names.len(),
        entrypoints: names,
        source_count,
        mapping_count,
        connector_count: connectors.len(),
        connectors,
        artifact_counts: artifact_counts(memory).map_err(print_error)?,
    })
}
