use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};

use crate::{
    lineage_registry::{parse_optional, saved_version, version_one},
    workspace_admin::{CompanyWorkspace, DIRECTORIES, print_error},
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

#[derive(Default, Deserialize)]
pub(crate) struct Models {
    #[serde(
        default = "version_one",
        deserialize_with = "saved_version",
        rename = "schema_version"
    )]
    _version: i64,
    pub(crate) champion: Option<Model>,
    #[serde(default)]
    pub(crate) challengers: Vec<Model>,
    #[serde(default)]
    retired: Vec<Model>,
    #[serde(default)]
    promotions: Vec<Promotion>,
}

#[derive(Deserialize)]
pub(crate) struct Model {
    pub(crate) model_id: String,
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

pub(crate) fn models(memory: &Dir) -> Result<Models, String> {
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
    Ok(models)
}

pub(crate) fn status(workspace: &CompanyWorkspace) -> Result<WorkspaceStatus, String> {
    let storage = workspace.storage();
    let memory = &storage.memory;
    let intake = workspace.intake()?;
    let models = models(memory)?;
    let names: Vec<_> = workspace
        .entrypoints()?
        .into_iter()
        .map(|item| item.name)
        .collect();
    let source_count = workspace.sources()?.len();
    let mapping_count = workspace.mappings()?.len();
    let connectors: Vec<_> = workspace
        .connectors()?
        .into_iter()
        .map(|manifest| manifest.name)
        .collect();
    let next = intake.round_summary();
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
