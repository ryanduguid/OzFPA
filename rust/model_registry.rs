//! Model version history and the checked promotion transition.

use std::{collections::BTreeSet, fs, io, path::Path};

use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};

use crate::{
    inputs::space,
    lineage_registry::{saved_version, version_one},
    research::{EpochEvidence, EpochStatus, ResearchEpoch, ResearchObjective, evaluate_challenger},
    workspace_admin::print_error,
    workspace_storage as storage,
    workspace_yaml::saved_record,
};

pub(crate) const MODEL_DIR: &str = "models";
pub(crate) const MODEL_REGISTRY: &str = "registry.yaml";

/// One registered champion, challenger or retired model.
#[derive(Debug, Deserialize, Serialize)]
pub struct ModelVersion {
    pub model_id: String,
    pub created: String,
    pub artifact: String,
    pub source_epoch: Option<String>,
    #[serde(default)]
    pub description: String,
}

/// The human decision to promote the specified challenger.
#[derive(Debug, Deserialize)]
pub struct ModelApproval {
    pub challenger_id: String,
    pub approved_by: String,
    pub approved_at: String,
    #[serde(default)]
    pub notes: String,
}

/// One applied promotion and its approval evidence.
#[derive(Debug, Deserialize, Serialize)]
pub struct PromotionRecord {
    pub from_model: String,
    pub to_model: String,
    pub epoch_id: String,
    pub approved_by: String,
    pub approved_at: String,
    #[serde(default)]
    pub notes: String,
}

/// The active model, candidate models and promotion history.
#[derive(Debug, Deserialize, Serialize)]
pub struct ModelRegistry {
    #[serde(default = "version_one", deserialize_with = "saved_version")]
    pub schema_version: i64,
    pub champion: Option<ModelVersion>,
    #[serde(default)]
    pub challengers: Vec<ModelVersion>,
    #[serde(default)]
    pub retired: Vec<ModelVersion>,
    #[serde(default)]
    pub promotions: Vec<PromotionRecord>,
}

impl Default for ModelRegistry {
    fn default() -> Self {
        Self {
            schema_version: version_one(),
            champion: None,
            challengers: Vec::new(),
            retired: Vec::new(),
            promotions: Vec::new(),
        }
    }
}

impl ModelRegistry {
    fn versions(&self) -> impl Iterator<Item = &ModelVersion> {
        self.champion
            .iter()
            .chain(&self.challengers)
            .chain(&self.retired)
    }

    fn validate(&self) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        for model in self.versions() {
            if !ids.insert(&model.model_id) {
                return Err(format!("model ids must be unique: {}", model.model_id));
            }
        }
        Ok(())
    }

    /// Register a candidate without changing the champion.
    ///
    /// # Errors
    ///
    /// Returns an error if an existing version already uses the model ID.
    pub fn register_challenger(&mut self, challenger: ModelVersion) -> Result<(), String> {
        self.validate()?;
        if self
            .versions()
            .any(|version| version.model_id == challenger.model_id)
        {
            return Err(format!(
                "model id already registered: {}",
                challenger.model_id
            ));
        }
        self.challengers.push(challenger);
        Ok(())
    }

    /// Apply a recorded human promotion to an in-memory registry.
    ///
    /// # Errors
    ///
    /// Returns an error for missing approval, stale model identities or
    /// evidence that fails to reproduce the stored eligibility.
    pub fn promote_challenger(
        &mut self,
        epoch: &ResearchEpoch,
        objective: &ResearchObjective,
        approval: ModelApproval,
    ) -> Result<(), String> {
        self.validate()?;
        if approval.approved_by.trim_matches(space).is_empty() {
            return Err("promotion requires approved_by".into());
        }
        if approval.approved_at.trim_matches(space).is_empty() {
            return Err("promotion requires approved_at".into());
        }
        check_eligibility(epoch, objective)?;
        if self
            .champion
            .as_ref()
            .is_some_and(|current| current.model_id != epoch.champion_id)
        {
            return Err("epoch champion does not match current registry champion".into());
        }
        let index = self
            .challengers
            .iter()
            .position(|candidate| candidate.model_id == approval.challenger_id)
            .ok_or_else(|| format!("challenger not found: {}", approval.challenger_id))?;
        let candidate = &self.challengers[index];
        if candidate.model_id != epoch.challenger_id {
            return Err("epoch challenger does not match registry challenger".into());
        }
        if candidate.source_epoch.as_deref() != Some(epoch.epoch_id.as_str()) {
            return Err("challenger source epoch does not match promotion epoch".into());
        }
        let candidate = self.challengers.remove(index);
        let previous = self.champion.replace(candidate);
        self.promotions.push(PromotionRecord {
            from_model: previous
                .as_ref()
                .map(|version| version.model_id.clone())
                .unwrap_or_default(),
            to_model: approval.challenger_id,
            epoch_id: epoch.epoch_id.clone(),
            approved_by: approval.approved_by,
            approved_at: approval.approved_at,
            notes: approval.notes,
        });
        self.retired.extend(previous);
        Ok(())
    }
}

fn check_eligibility(epoch: &ResearchEpoch, objective: &ResearchObjective) -> Result<(), String> {
    epoch.validate()?;
    let evaluation = epoch
        .evaluation
        .as_ref()
        .filter(|evaluation| epoch.status == EpochStatus::Proposed && evaluation.promotion_eligible)
        .ok_or("promotion requires a proposed, promotion-eligible epoch")?;
    if objective.complexity_penalty != 0.0
        && (evaluation.champion_complexity.is_none() || evaluation.challenger_complexity.is_none())
    {
        return Err("stored evaluation lacks complexity inputs; evaluate it again".into());
    }
    let recomputed = evaluate_challenger(
        objective,
        EpochEvidence {
            champion_metrics: evaluation.champion_metrics.clone(),
            challenger_metrics: evaluation.challenger_metrics.clone(),
            checks: epoch.checks.clone(),
            champion_complexity: evaluation.champion_complexity.unwrap_or_default(),
            challenger_complexity: evaluation.challenger_complexity.unwrap_or_default(),
        },
    )?;
    if !recomputed.promotion_eligible || recomputed.complexity_cost != evaluation.complexity_cost {
        return Err("stored evaluation does not reproduce: recomputed evaluation is not promotion_eligible or its complexity cost changed".into());
    }

    Ok(())
}

pub(crate) fn read_registry(memory: &Dir) -> Result<ModelRegistry, String> {
    let Some(text) = storage::read(memory, &[MODEL_DIR], MODEL_REGISTRY).map_err(print_error)?
    else {
        return Ok(ModelRegistry::default());
    };
    parse_registry(&text)
}

fn parse_registry(text: &str) -> Result<ModelRegistry, String> {
    let registry: ModelRegistry = saved_record(text)?;
    registry.validate()?;
    Ok(registry)
}

// A broken link can also report NotFound. Only a genuinely missing
// registry, possibly below missing directories, denotes an empty ledger.
pub(crate) fn absent(path: &Path) -> bool {
    for entry in path.ancestors() {
        match entry.symlink_metadata() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Ok(_) => return entry != path && entry.is_dir(),
            Err(_) => return false,
        }
    }
    !path.as_os_str().is_empty()
}

/// Read model versions and approval history. A missing file yields an empty registry.
/// For a live workspace use [`crate::CompanyWorkspace::model_registry`] to share its lock.
///
/// # Errors
///
/// Returns an error for a broken path, unreadable or malformed file or repeated model ID.
pub fn load_model_registry(path: &Path) -> Result<ModelRegistry, String> {
    match fs::read_to_string(path) {
        Ok(text) => parse_registry(&text),
        Err(error) if error.kind() == io::ErrorKind::NotFound && absent(path) => {
            Ok(ModelRegistry::default())
        }
        Err(error) => Err(print_error(error)),
    }
}
