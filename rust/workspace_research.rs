//! Persist research records and model history in the existing workspace layout.

use std::{fs, io, path::Path};

use cap_std::{ambient_authority, fs::Dir};
use serde::{Deserialize, Serialize};

use crate::{
    CompanyWorkspace,
    mcp_workspace::Staged,
    model_registry::{
        MODEL_DIR, MODEL_REGISTRY, ModelApproval, ModelRegistry, ModelVersion, read_registry,
    },
    research::{EpochStatus, ResearchEpoch, ResearchObjective, check_epoch_id},
    workspace_admin::{MEMORY, print_error},
    workspace_learning::saved_record,
    workspace_storage as storage,
};

const RESEARCH: &str = "research";
const OBJECTIVE: &str = "objective.yaml";
const EPOCH_SUFFIX: &str = ".epoch.yaml";

pub(crate) fn read_objective(memory: &Dir, path: &Path) -> Result<ResearchObjective, String> {
    let text = storage::read(memory, &[RESEARCH], OBJECTIVE)
        .map_err(print_error)?
        .ok_or_else(|| {
            format!(
                "research objective not found: {}",
                path.join(RESEARCH).join(OBJECTIVE).display()
            )
        })?;
    parse_objective(&text)
}

fn parse_objective(text: &str) -> Result<ResearchObjective, String> {
    let objective: ResearchObjective = saved_record(text)?;
    objective.validate()?;
    Ok(objective)
}

/// Load and validate one research objective outside a company workspace.
///
/// # Errors
///
/// Returns an error if the file is missing, unreadable or has invalid metrics or checks.
pub fn load_research_objective(path: &Path) -> Result<ResearchObjective, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    parse_objective(&text).map_err(|error| format!("{}: {error}", path.display()))
}

fn parse_epoch(name: &str, text: &str) -> Result<ResearchEpoch, String> {
    (|| {
        let epoch: ResearchEpoch = saved_record(text)?;
        epoch.validate()?;
        Ok(epoch)
    })()
    .map_err(|error: String| format!("{name}: {error}"))
}

fn promotion_epoch(memory: &Dir, name: &str, epoch_id: &str) -> Result<ResearchEpoch, String> {
    let contents = storage::read(memory, &[RESEARCH], name)
        .map_err(print_error)?
        .ok_or_else(|| format!("research epoch not found: {name}"))?;
    let epoch = parse_epoch(name, &contents)?;
    if epoch.epoch_id != epoch_id {
        return Err("epoch_id does not match its filename".into());
    }

    Ok(epoch)
}

/// Read one saved epoch and validate its evidence and status.
///
/// # Errors
///
/// Returns an error if the file cannot be read or fails validation.
pub fn load_epoch(path: &Path) -> Result<ResearchEpoch, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    parse_epoch(&path.to_string_lossy(), &text)
}

fn epochs_in(directory: Dir) -> Result<Vec<ResearchEpoch>, String> {
    storage::records_in(directory, EPOCH_SUFFIX)?
        .map(|(name, contents)| parse_epoch(&name, &contents?))
        .collect()
}

/// Read `*.epoch.yaml` files in filename order. A missing directory yields no epochs.
/// For a live workspace use [`CompanyWorkspace::research_epochs`] to share its lock.
///
/// # Errors
///
/// Returns an error if the directory cannot be opened or a record is linked,
/// unreadable or invalid. No partial history is returned.
pub fn load_epochs(directory: &Path) -> Result<Vec<ResearchEpoch>, String> {
    match Dir::open_ambient_dir(directory, ambient_authority()) {
        Ok(directory) => epochs_in(directory),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(print_error(error)),
    }
}

#[derive(Deserialize)]
struct SavedEpochStatus {
    #[serde(default)]
    status: EpochStatus,
}

// JSON records are readable as YAML and preserve strings that YAML 1.1 would coerce.
fn record_text(value: &impl Serialize) -> Result<String, String> {
    let mut text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    text.push('\n');
    Ok(text)
}

fn staged_record(parent: Dir, name: &str, record: &impl Serialize) -> Result<Staged, String> {
    storage::require_writable(&parent, name).map_err(print_error)?;
    let staged = storage::stage_text(parent, name, &record_text(record)?).map_err(print_error)?;
    staged.check_inputs(&[]).map_err(print_error)?;
    #[cfg(unix)]
    staged.keep_ordinary_permissions().map_err(print_error)?;
    Ok(staged)
}

impl CompanyWorkspace {
    /// Load the research metrics and hard checks from this workspace.
    ///
    /// # Errors
    ///
    /// Returns an error if the objective is missing, unreadable or invalid.
    pub fn research_objective(&self) -> Result<ResearchObjective, String> {
        let storage = self.storage();
        storage.read_consistent(|| read_objective(&storage.memory, &self.root_path().join(MEMORY)))
    }

    /// Save a validated replacement objective.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid metrics or if the record cannot be written safely.
    pub fn replace_research_objective(&self, objective: &ResearchObjective) -> Result<(), String> {
        objective.validate()?;
        let storage = self.storage();
        let _lock = storage.lock().map_err(print_error)?;
        storage::write(
            &storage.memory,
            &self.root_path().join(MEMORY),
            &[RESEARCH],
            OBJECTIVE,
            &record_text(objective)?,
            true,
        )
        .map_err(print_error)
    }

    /// List valid saved research epochs in filename order.
    ///
    /// # Errors
    ///
    /// Returns an error if any epoch record cannot be read or validated.
    pub fn research_epochs(&self) -> Result<Vec<ResearchEpoch>, String> {
        let storage = self.storage();
        storage.read_consistent(|| {
            storage::existing_folder(&storage.memory, &[RESEARCH])
                .map_err(print_error)?
                .map_or_else(|| Ok(Vec::new()), epochs_in)
        })
    }

    /// Record an epoch, refusing to replace an existing one without explicit overwrite.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid evidence, duplicate files or unsafe writes.
    pub fn record_research_epoch(
        &self,
        epoch: &ResearchEpoch,
        overwrite: bool,
    ) -> Result<(), String> {
        epoch.validate()?;
        if epoch.status == EpochStatus::Promoted {
            return Err("record an approved promotion with model-promote".into());
        }
        let storage = self.storage();
        let _lock = storage.lock().map_err(print_error)?;
        let name = format!("{}{EPOCH_SUFFIX}", epoch.epoch_id);
        let registry = read_registry(&storage.memory)?;
        if registry
            .promotions
            .iter()
            .any(|record| record.epoch_id == epoch.epoch_id)
        {
            return Err("promoted research epochs are immutable".into());
        }
        let root = self.root_path().join(MEMORY);
        let text = record_text(epoch)?;
        if overwrite {
            if let Some(previous) =
                storage::read(&storage.memory, &[RESEARCH], &name).map_err(print_error)?
                && saved_record::<SavedEpochStatus>(&previous)?.status == EpochStatus::Promoted
            {
                return Err("promoted research epochs are immutable".into());
            }
            storage::write(&storage.memory, &root, &[RESEARCH], &name, &text, true)
        } else {
            storage::write_new(&storage.memory, &root, &[RESEARCH], &name, &text)
        }
        .map_err(print_error)
    }

    /// Read the current champion, challengers and promotion history.
    ///
    /// # Errors
    ///
    /// Returns an error for duplicate model IDs or unreadable records.
    pub fn model_registry(&self) -> Result<ModelRegistry, String> {
        let storage = self.storage();
        storage.read_consistent(|| read_registry(&storage.memory))
    }

    /// Register a challenger and preserve all other entries.
    ///
    /// # Errors
    ///
    /// Returns an error for duplicate IDs, invalid records or unsafe writes.
    pub fn register_model(&self, challenger: ModelVersion) -> Result<ModelRegistry, String> {
        let storage = self.storage();
        let _lock = storage.lock().map_err(print_error)?;
        let mut registry = read_registry(&storage.memory)?;
        registry.register_challenger(challenger)?;
        storage::write(
            &storage.memory,
            &self.root_path().join(MEMORY),
            &[MODEL_DIR],
            MODEL_REGISTRY,
            &record_text(&registry)?,
            true,
        )
        .map_err(print_error)?;
        Ok(registry)
    }

    /// Record a human-approved promotion and mark its epoch as promoted.
    ///
    /// # Errors
    ///
    /// Returns an error if the approval or evidence does not match the current
    /// registry, or if the two records cannot be published safely.
    pub fn promote_model(
        &self,
        epoch_id: &str,
        approval: ModelApproval,
    ) -> Result<ModelRegistry, String> {
        check_epoch_id(epoch_id)?;
        let storage = self.storage();
        let _lock = storage.lock().map_err(print_error)?;
        let memory = &storage.memory;
        let root = self.root_path().join(MEMORY);
        let name = format!("{epoch_id}{EPOCH_SUFFIX}");
        let mut epoch = promotion_epoch(memory, &name, epoch_id)?;
        let objective = read_objective(memory, &root)?;
        let mut registry = read_registry(memory)?;
        registry.promote_challenger(&epoch, &objective, approval)?;
        epoch.status = EpochStatus::Promoted;
        let research = storage::folder(memory, &[RESEARCH], false).map_err(print_error)?;
        let models = storage::folder(memory, &[MODEL_DIR], false).map_err(print_error)?;
        let previous = storage::stage_previous(&research, &name).map_err(print_error)?;
        let epoch = staged_record(research, &name, &epoch)?;
        let ledger = staged_record(models, MODEL_REGISTRY, &registry)?;
        epoch
            .publish_pair(
                Some(previous),
                &ledger,
                true,
                &root.join(RESEARCH),
                &root.join(MODEL_DIR),
            )
            .map_err(print_error)?;
        Ok(registry)
    }
}
