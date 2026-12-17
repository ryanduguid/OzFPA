//! Initialise and maintain the workspace records of an OzFPA company.

use std::{
    io,
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

use serde::Serialize;

use crate::{
    lineage_registry::{MappingRegistry, MappingRule, SourceRecord, SourceRegistry, scalar},
    workspace_context::{self, MemoryContext},
    workspace_entrypoints::{CompanyEntrypoint, ENTRYPOINTS_FILE, EntrypointRegistry},
    workspace_intake::{INTAKE_FILE, Intake, IntakeRecord},
    workspace_learning::{self, Correction, Experiment, Scorecard},
    workspace_onboarding::render_profile,
    workspace_status::{self, WorkspaceStatus},
    workspace_storage::{self as storage, WorkspaceStorage},
};

pub(crate) const MEMORY: &str = ".fpa";
pub(crate) const DIRECTORIES: &[&str] = &[
    "sources",
    "mappings",
    "corrections",
    "forecasts",
    "experiments",
    "decisions",
    "models",
    "research",
];
const GENERATED: &[&str] = &["connectors", "models", "skills", "agents"];
const REGISTRY: &str = "registry.yaml";

const OBJECTIVE: &str = "metrics:\n- name: ending_cash_error\n  weight: 0.4\n  direction: lower\n- name: ebitda_error\n  weight: 0.3\n  direction: lower\n- name: revenue_error\n  weight: 0.2\n  direction: lower\n- name: gross_margin_error\n  weight: 0.1\n  direction: lower\nhard_checks:\n- source reconciliation\n- accounting invariants\n- holdout separation\nmin_improvement: 0.02\ncomplexity_penalty: 0.01\nmax_metric_regression: null\n";
const MODELS: &str =
    "schema_version: 1\nchampion: null\nchallengers: []\nretired: []\npromotions: []\n";
const ENTRYPOINTS: &str = "schema_version: 1\nentrypoints: []\n";
const INDEX: &str = "\n\n- `intake.md`: onboarding facts, evidence, confidence, and open questions
- `business-profile.md`: durable business context derived from intake
- `sources/`: source inventory and data provenance
- `mappings/`: account and operational-data mappings
- `corrections/`: typed human corrections recorded by fpa-capture-correction, applied via pyfpa.apply_corrections
- `forecasts/`: immutable forecast snapshots and their scores, written by pyfpa.backtest
- `scorecard.md`: rendered forecast track record across all scored periods
- `learnings.md`: accepted model changes with evidence and backtest delta
- `experiments/`: model hypotheses, evidence, checks, and ratification decisions
- `decisions/`: material CFO decisions and approvals
- `models/`: champion/challenger history and generated entrypoints
- `research/`: immutable autonomous research epochs
- `../connectors/generated/`: fixture-tested company data access
";

/// The result of seeding a workspace, including its retained business name.
#[derive(Debug, Serialize)]
pub struct InitResult {
    pub created: bool,
    pub business_name: String,
}

/// An open OzFPA company workspace with access to its registry files.
pub struct CompanyWorkspace {
    root: PathBuf,
    storage: WorkspaceStorage,
}

impl CompanyWorkspace {
    /// Open an existing workspace. An absent .fpa directory returns `None`.
    ///
    /// # Errors
    ///
    /// Returns an error for unreadable or linked workspace memory.
    pub fn open(root: &Path) -> io::Result<Option<Self>> {
        Ok(WorkspaceStorage::open(root)?.map(|storage| Self {
            root: root.to_owned(),
            storage,
        }))
    }

    /// Seed missing files under the selected company directory.
    ///
    /// # Errors
    ///
    /// Returns an error when a required path is unsafe, unreadable or cannot
    /// be written. Retrying preserves the files already installed.
    pub fn initialize(root: &Path, name: &str) -> Result<InitResult, String> {
        let (storage, created) = WorkspaceStorage::create(root).map_err(print_error)?;
        let workspace = Self {
            root: root.to_owned(),
            storage,
        };
        let _lock = workspace.storage.lock().map_err(print_error)?;
        let memory = &workspace.storage.memory;
        let memory_path = root.join(MEMORY);
        for directory in DIRECTORIES {
            storage::folder(memory, &[directory], true).map_err(print_error)?;
        }
        for namespace in GENERATED {
            storage::folder(&workspace.storage.root, &[namespace, "generated"], true)
                .map_err(print_error)?;
        }
        for (directory, file, contents) in [
            ("sources", REGISTRY, SourceRegistry::default().yaml()),
            ("mappings", REGISTRY, MappingRegistry::default().yaml()),
            ("research", "objective.yaml", OBJECTIVE.into()),
            ("models", REGISTRY, MODELS.into()),
            ("models", "entrypoints.yaml", ENTRYPOINTS.into()),
        ] {
            storage::write(memory, &memory_path, &[directory], file, &contents, false)
                .map_err(print_error)?;
        }
        for (file, contents) in [
            (
                INTAKE_FILE,
                format!(
                    "---\nschema_version: 1\nbusiness_name: {}\nfacts: []\n---\n",
                    scalar(name)
                ),
            ),
            ("business-profile.md", render_profile(name, &[])),
            ("scorecard.md", "# Forecast Scorecard\n".into()),
            ("learnings.md", "# Learnings\n".into()),
            ("MEMORY.md", format!("# {name} FP&A Memory{INDEX}")),
        ] {
            storage::write(memory, &memory_path, &[], file, &contents, false)
                .map_err(print_error)?;
        }
        Ok(InitResult {
            created,
            business_name: workspace.intake()?.business_name,
        })
    }

    /// Read the current intake and its Markdown notes.
    ///
    /// # Errors
    ///
    /// Returns an error for an absent, unreadable or invalid intake document.
    pub fn intake(&self) -> Result<Intake, String> {
        let path = self.root.join(MEMORY).join(INTAKE_FILE);
        let contents = storage::read(&self.storage.memory, &[], INTAKE_FILE)
            .map_err(print_error)?
            .ok_or_else(|| format!("intake not found: {}", path.display()))?;
        Intake::from_markdown(&contents)
            .map_err(|error| format!("invalid intake {}: {error}", path.display()))
    }

    /// Record one intake fact and return the saved snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid input or an intake that cannot be safely updated.
    pub fn record_intake(&self, input: IntakeRecord) -> Result<Intake, String> {
        let _lock = self.storage.lock().map_err(print_error)?;
        let mut intake = self.intake()?;
        intake.record(input)?;
        storage::write(
            &self.storage.memory,
            &self.root.join(MEMORY),
            &[],
            INTAKE_FILE,
            &intake.to_markdown(),
            true,
        )
        .map_err(print_error)?;
        Ok(intake)
    }

    /// Save a correction as a new file in the open workspace.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid input, an existing record or an unsafe path.
    pub fn record_correction(&self, correction: &Correction) -> Result<(), String> {
        correction.save(&self.storage.memory, &self.root.join(MEMORY))
    }

    /// Read and validate corrections in filename order.
    ///
    /// # Errors
    ///
    /// Returns an error for an unreadable or invalid record.
    pub fn corrections(&self) -> Result<Vec<Correction>, String> {
        workspace_learning::corrections(&self.storage.memory)
    }

    /// Save a validated experiment in the workspace and return its path.
    /// A recorded decision never changes the active model.
    ///
    /// # Errors
    ///
    /// Refuses invalid records, unsafe paths and existing files without explicit overwrite.
    pub fn record_experiment(
        &self,
        experiment: &Experiment,
        overwrite: bool,
    ) -> Result<PathBuf, String> {
        experiment.validate()?;
        workspace_learning::check_record_slug(&experiment.slug, "experiment")?;
        let name = format!("{}.experiment.yaml", experiment.slug);
        let value = yaml_serde::to_value(experiment).map_err(|e| e.to_string())?;
        let text = crate::snapshot::snapshot_text(&value)?;
        let memory = &self.storage.memory;
        let root = self.root.join(MEMORY);
        let _lock = self.storage.lock().map_err(print_error)?;
        if overwrite {
            storage::write(memory, &root, &["experiments"], &name, &text, true)
        } else {
            storage::write_new(memory, &root, &["experiments"], &name, &text)
        }
        .map_err(print_error)?;
        Ok(root.join("experiments").join(name))
    }

    /// Read and validate experiments in filename order.
    ///
    /// # Errors
    ///
    /// Returns an error for an unreadable or invalid record.
    pub fn experiments(&self) -> Result<Vec<Experiment>, String> {
        workspace_learning::experiments(&self.storage.memory)
    }

    /// Render the saved forecasts and replace the derived scorecard.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid snapshots or failure to publish the report.
    pub fn render_scorecard(&self) -> Result<Scorecard, (&'static str, String)> {
        workspace_learning::scorecard(&self.storage.memory, &self.root.join(MEMORY))
    }

    /// Retrieve a bounded context pack from canonical workspace records.
    ///
    /// # Errors
    ///
    /// Returns an error when the workspace cannot be read.
    pub fn context_pack(
        &self,
        task: &str,
        categories: &[String],
        limit: NonZeroUsize,
    ) -> Result<MemoryContext, String> {
        workspace_context::context_pack(&self.storage.memory, task, categories, limit)
    }

    /// Read the saved source records in registry order.
    ///
    /// # Errors
    ///
    /// Returns an error for unreadable or invalid registry contents.
    pub fn sources(&self) -> Result<Vec<SourceRecord>, String> {
        Ok(self.source_registry()?.sources)
    }

    /// Read the saved company entrypoints in registry order.
    ///
    /// # Errors
    ///
    /// Returns an error for unreadable or invalid registry contents.
    pub fn entrypoints(&self) -> Result<Vec<CompanyEntrypoint>, String> {
        Ok(self.entrypoint_registry()?.entrypoints)
    }

    /// Add or replace an entrypoint and return the saved record and total.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid input, a duplicate without overwrite or
    /// a registry that cannot be updated.
    pub fn register_entrypoint(
        &self,
        entrypoint: CompanyEntrypoint,
        overwrite: bool,
    ) -> Result<(CompanyEntrypoint, usize), String> {
        let _lock = self.storage.lock().map_err(print_error)?;
        let mut registry = self.entrypoint_registry()?;
        let entrypoint = registry.register(entrypoint, overwrite)?;
        storage::write(
            &self.storage.memory,
            &self.root.join(MEMORY),
            &["models"],
            ENTRYPOINTS_FILE,
            &registry.yaml(),
            true,
        )
        .map_err(print_error)?;
        Ok((entrypoint, registry.entrypoints.len()))
    }

    /// Read the saved mapping rules in registry order.
    ///
    /// # Errors
    ///
    /// Returns an error for unreadable or invalid registry contents.
    pub fn mappings(&self) -> Result<Vec<MappingRule>, String> {
        Ok(self.mapping_registry()?.mappings)
    }

    /// Add or explicitly replace a source. Returns the saved source and total.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid data, an existing key without overwrite,
    /// or a registry that cannot be safely read or updated.
    pub fn register_source(
        &self,
        source: SourceRecord,
        overwrite: bool,
    ) -> Result<(SourceRecord, usize), String> {
        let _lock = self.storage.lock().map_err(print_error)?;
        let mut registry = self.source_registry()?;
        let source = registry.register(source, overwrite)?;
        storage::write(
            &self.storage.memory,
            &self.root.join(MEMORY),
            &["sources"],
            REGISTRY,
            &registry.yaml(),
            true,
        )
        .map_err(print_error)?;
        Ok((source, registry.sources.len()))
    }

    /// Add or explicitly replace a mapping. Returns the saved rule and total.
    ///
    /// # Errors
    ///
    /// Returns an error if the source is absent, the rule is invalid or
    /// already present without overwrite, or a registry cannot be updated.
    pub fn register_mapping(
        &self,
        rule: MappingRule,
        overwrite: bool,
    ) -> Result<(MappingRule, usize), String> {
        let _lock = self.storage.lock().map_err(print_error)?;
        if !self
            .source_registry()?
            .sources
            .iter()
            .any(|source| source.source_id == rule.source_id)
        {
            return Err(format!("source is not registered: {}", rule.source_id));
        }
        let mut registry = self.mapping_registry()?;
        let rule = registry.register(rule, overwrite)?;
        storage::write(
            &self.storage.memory,
            &self.root.join(MEMORY),
            &["mappings"],
            REGISTRY,
            &registry.yaml(),
            true,
        )
        .map_err(print_error)?;
        Ok((rule, registry.mappings.len()))
    }

    /// Summarise intake, generated entries, registries and saved artifacts.
    ///
    /// # Errors
    ///
    /// Returns an error for unreadable paths or invalid workspace metadata.
    pub fn status(&self) -> Result<WorkspaceStatus, String> {
        workspace_status::status(self)
    }

    pub(crate) fn storage(&self) -> &WorkspaceStorage {
        &self.storage
    }

    pub(crate) fn root_path(&self) -> &Path {
        &self.root
    }

    fn source_registry(&self) -> Result<SourceRegistry, String> {
        let content =
            storage::read(&self.storage.memory, &["sources"], REGISTRY).map_err(print_error)?;
        SourceRegistry::parse(content.as_deref().unwrap_or(""))
    }

    fn entrypoint_registry(&self) -> Result<EntrypointRegistry, String> {
        let content = storage::read(&self.storage.memory, &["models"], ENTRYPOINTS_FILE)
            .map_err(print_error)?;
        EntrypointRegistry::parse(content.as_deref().unwrap_or(""))
    }

    fn mapping_registry(&self) -> Result<MappingRegistry, String> {
        let content =
            storage::read(&self.storage.memory, &["mappings"], REGISTRY).map_err(print_error)?;
        MappingRegistry::parse(content.as_deref().unwrap_or(""))
    }
}

pub(crate) fn print_error(error: io::Error) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_retry_preserves_existing_files_and_updates_the_registry() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let first = CompanyWorkspace::initialize(root, "Rain Gauge Accounting").unwrap();
        assert!(first.created);
        let workspace = CompanyWorkspace::open(root).unwrap().unwrap();
        let (source, count) = workspace
            .register_source(
                SourceRecord {
                    source_id: "rain-gauge".into(),
                    kind: "local_file".into(),
                    location: "unopened.csv".into(),
                    entity: " Example Company ".into(),
                    currency: "aud".into(),
                    periods: vec![" 2026-01 ".into(), "2026-01".into()],
                    extraction_method: "Demo file".into(),
                    refreshed_at: "2026-12-05".into(),
                    notes: "no".into(),
                },
                false,
            )
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(source.periods, ["2026-01"]);
        let duplicate = workspace.register_source(source, false).unwrap_err();
        assert!(duplicate.contains("already registered"));
        let marker = root.join(MEMORY).join("MEMORY.md");
        std::fs::write(&marker, b"# Keep this text\n").unwrap();
        let second = CompanyWorkspace::initialize(root, "Other").unwrap();
        assert!(!second.created);
        assert_eq!(second.business_name, "Rain Gauge Accounting");
        assert_eq!(std::fs::read(marker).unwrap(), b"# Keep this text\n");
        let status = workspace.status().unwrap();
        assert_eq!(status.source_count, 1);
        assert_eq!(status.next_question_topic, Some("business"));
        assert_eq!(workspace.sources().unwrap()[0].notes, "no");
    }
}
