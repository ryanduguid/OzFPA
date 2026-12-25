// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! Shared portfolio library storage, promotion, seeding and withdrawal.
//!
//! Native Rust mirror of `pyfpa/portfolio/library.py`. Enforces the default-deny
//! practitioner approval boundary on both writes (promotion) and reads (seeding).

use std::collections::BTreeMap;
use std::fs;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;
use tempfile::NamedTempFile;

use super::PriorCandidate;
use super::SkillCandidate;
use super::approval::check_prior_approval;
use super::approval::check_skill_approval;
use super::approval::path_err;
use super::approval::prior_candidate_digest;
use super::approval::record_screen_findings;
use super::approval::refuse_link_if_exists;
use super::approval::resolved_support;
use super::approval::skill_candidate_digest;
use super::approval::skill_tree;
use super::approval::validation_is_attested;
use super::approval::workspace_id;
use super::client_root;
use crate::workspace_learning::saved_record;

/// Result of cross-client validation stamped with this process's HMAC attestation.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AttestedPriorValidation {
    /// Mean leave-one-out holdout fitness delta, if at least one fold succeeded.
    pub mean_delta: Option<f64>,
    /// Number of completed cross-client validation folds.
    pub n_folds: usize,
    /// Whether the candidate met the promotion validation threshold.
    pub validated: bool,
    /// Number of candidate folds refused due to missing or invalid data.
    pub refused_folds: usize,
    /// Lowercase SHA-256 hex digest of the validated candidate.
    pub candidate_digest: String,
    /// Per-process HMAC-SHA256 attestation tag over digest, folds and mean delta.
    pub attestation: String,
}

/// One promoted prior stored inside `<library>/priors/<business_type>.yaml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PromotedPrior {
    /// Dotted driver override path inside an entity configuration.
    pub driver: String,
    /// Promoted median driver value.
    pub value: f64,
    /// Candidate SHA-256 digest binding the prior to its promotion approval.
    #[serde(default)]
    pub candidate_digest: Option<String>,
    /// Opaque workspace identifiers of the contributing clients.
    #[serde(default)]
    pub support_ids: Vec<String>,
    /// Cross-client holdout fitness delta recorded at promotion time.
    #[serde(default)]
    pub cross_client_holdout_delta: Option<f64>,
    /// Number of leave-one-out folds recorded at promotion time.
    #[serde(default)]
    pub n_folds: Option<usize>,
}

/// Contents of a portfolio library: promoted priors by business type and promoted skill names.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PortfolioLibrary {
    /// Promoted priors grouped by business type.
    pub priors: BTreeMap<String, Vec<PromotedPrior>>,
    /// Sorted names of promoted skills present in the library.
    pub skills: Vec<String>,
}

/// One seed provenance entry recorded in a receiving workspace's `.fpa/library-seeds.yaml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSeed {
    /// Library root path supplying the promoted prior.
    pub library: String,
    /// Dotted driver override path applied to the receiving config.
    pub driver: String,
    /// Promoted driver value applied.
    pub value: f64,
    /// Candidate SHA-256 digest of the promoted prior.
    pub candidate_digest: String,
    /// ISO date or timestamp when the workspace was seeded.
    pub seeded_at: String,
}

/// Output of [`seed_from_library`]: the validated seeded YAML and applied seed records.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SeededConfig {
    /// Validated entity configuration YAML after applying promoted priors.
    pub config_yaml: String,
    /// Provenance records written for each applied prior.
    pub seeds: Vec<WorkspaceSeed>,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct PriorFile {
    #[serde(rename = "type", default)]
    business_type: String,
    #[serde(default)]
    priors: Vec<PromotedPrior>,
}

#[derive(Serialize, Deserialize)]
struct WorkspacesIndex {
    schema_version: u32,
    workspaces: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct WorkspaceSeedsFile {
    schema_version: u32,
    seeds: Vec<WorkspaceSeed>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct LibrarySeedEntry {
    workspace_id: String,
    driver: String,
    candidate_digest: String,
    seeded_at: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct LibrarySeedsFile {
    schema_version: u32,
    seeds: Vec<LibrarySeedEntry>,
}

fn safe_child(directory: &Path, name: &str) -> Result<PathBuf, String> {
    let dir_name = directory
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    let invalid =
        || format!("unsafe library name {name:?}: it must name a direct child of {dir_name}/");
    let bad_name =
        name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\');
    let mut valid_child = None;
    if !bad_name {
        refuse_link_if_exists(directory)?;
        let child = directory.join(name);
        refuse_link_if_exists(&child)?;
        let dir_resolved = client_root(directory).map_err(|error| error.to_string())?;
        let path_resolved = client_root(&child).map_err(|error| error.to_string())?;
        valid_child = (path_resolved.parent() == Some(dir_resolved.as_path())).then_some(child);
    }
    valid_child.ok_or_else(invalid)
}

pub(super) fn append_log(library: &Path, line: &str) -> Result<(), String> {
    path_err(library, fs::create_dir_all(library))?;
    let log = library.join("library-log.md");
    let header = if log.exists() {
        ""
    } else {
        "# Library Log\n\n"
    };
    let mut file = path_err(
        &log,
        OpenOptions::new().create(true).append(true).open(&log),
    )?;
    path_err(&log, writeln!(file, "{header}{line}"))
}

fn staged_text(path: &Path, text: &str) -> Result<NamedTempFile, String> {
    let parent = path.parent().expect("yaml file has parent directory");
    let mut temp = path_err(parent, NamedTempFile::new_in(parent))?;
    path_err(path, temp.write_all(text.as_bytes()))?;
    #[cfg(unix)]
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.is_file()
    {
        path_err(path, temp.as_file().set_permissions(meta.permissions()))?;
    }
    path_err(path, temp.as_file().sync_all())?;
    Ok(temp)
}

pub(in crate::portfolio) fn write_atomic_text(path: &Path, text: &str) -> Result<(), String> {
    let temp = staged_text(path, text)?;
    path_err(path, temp.persist(path).map(|_| ()).map_err(|e| e.error))
}

/// Create `path` with all of `text`, or not at all. A file already there is kept and refused.
pub(in crate::portfolio) fn create_atomic_text(path: &Path, text: &str) -> Result<(), String> {
    let temp = staged_text(path, text)?;
    path_err(
        path,
        temp.persist_noclobber(path)
            .map(|_| ())
            .map_err(|e| e.error),
    )
}

fn write_yaml_file<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let parent = path.parent().expect("yaml file has parent directory");
    path_err(parent, fs::create_dir_all(parent))?;
    let mut text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    text.push('\n');
    write_atomic_text(path, &text)
}

pub(super) fn load_workspace_paths(library: &Path) -> Result<BTreeMap<String, String>, String> {
    let path = library.join("provenance").join("workspaces.yaml");
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let text = path_err(&path, fs::read_to_string(&path))?;
    if text.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let doc: WorkspacesIndex = path_err(&path, saved_record(&text))?;
    Ok(doc.workspaces)
}

pub(super) fn record_workspace_ids(
    library: &Path,
    paths: &[String],
) -> Result<Vec<String>, String> {
    let path = library.join("provenance").join("workspaces.yaml");
    let mut workspaces = load_workspace_paths(library)?;
    let mut identifiers = Vec::with_capacity(paths.len());
    for workspace in paths {
        let id = workspace_id(Path::new(workspace))?;
        workspaces.insert(id.clone(), workspace.clone());
        identifiers.push(id);
    }
    write_yaml_file(
        &path,
        &WorkspacesIndex {
            schema_version: 1,
            workspaces,
        },
    )?;
    Ok(identifiers)
}

pub(super) fn read_yaml_paths(dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    for entry in path_err(dir, fs::read_dir(dir))? {
        let path = path_err(dir, entry)?.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("yaml") {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

/// Read all promoted priors and skill names currently stored in `library`.
///
/// # Errors
///
/// Returns an error if any YAML file in `priors/` is unreadable or invalid.
pub fn load_library(library: &Path) -> Result<PortfolioLibrary, String> {
    let mut priors = BTreeMap::new();
    for path in read_yaml_paths(&library.join("priors"))? {
        let text = path_err(&path, fs::read_to_string(&path))?;
        let doc: PriorFile = if text.trim().is_empty() {
            PriorFile::default()
        } else {
            path_err(&path, saved_record(&text))?
        };
        let key = if doc.business_type.is_empty() {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("")
                .to_owned()
        } else {
            doc.business_type
        };
        priors.insert(key, doc.priors);
    }
    let skills_dir = library.join("skills");
    let mut skills = Vec::new();
    if skills_dir.exists() {
        for entry in path_err(&skills_dir, fs::read_dir(&skills_dir))? {
            let name = path_err(&skills_dir, entry)?
                .file_name()
                .to_string_lossy()
                .into_owned();
            skills.push(name);
        }
        skills.sort();
    }
    Ok(PortfolioLibrary { priors, skills })
}

fn verify_prior_validation(
    digest: &str,
    validation: &AttestedPriorValidation,
) -> Result<f64, String> {
    let Some(mean_delta) = validation.mean_delta else {
        return Err("prior requires successful validation across at least two folds".to_owned());
    };
    if !validation.validated || validation.n_folds < 2 {
        return Err("prior requires successful validation across at least two folds".to_owned());
    }
    if validation.candidate_digest != digest {
        return Err("validation does not carry this candidate's digest: re-run \
             validate_prior_candidate with the candidate being promoted"
            .to_owned());
    }
    if !validation_is_attested(
        &validation.candidate_digest,
        validation.n_folds,
        mean_delta,
        &validation.attestation,
    ) {
        return Err(
            "validation carries no attestation from validate_prior_candidate in this \
             process: run validate_prior_candidate against the candidate and promote \
             from its result"
                .to_owned(),
        );
    }
    Ok(mean_delta)
}

fn load_or_init_prior_file(path: &Path, business_type: &str) -> Result<PriorFile, String> {
    if !path.is_file() {
        return Ok(PriorFile {
            business_type: business_type.to_owned(),
            priors: Vec::new(),
        });
    }
    let text = path_err(path, fs::read_to_string(path))?;
    if text.trim().is_empty() {
        return Ok(PriorFile {
            business_type: business_type.to_owned(),
            priors: Vec::new(),
        });
    }
    path_err(path, saved_record(&text))
}

/// Promote an attested, practitioner-approved [`PriorCandidate`] into `library`.
///
/// # Errors
///
/// Returns an error if the business type is unsafe, validation is not attested or
/// covered by an approval, or writing fails.
pub fn promote_prior(
    library: &Path,
    candidate: &PriorCandidate,
    validation: &AttestedPriorValidation,
) -> Result<(), String> {
    let path = safe_child(
        &library.join("priors"),
        &format!("{}.yaml", candidate.business_type),
    )?;
    let digest = prior_candidate_digest(candidate)?;
    let mean_delta = verify_prior_validation(&digest, validation)?;
    let (approval, findings) = check_prior_approval(library, candidate)?;
    let support_ids = record_workspace_ids(library, &resolved_support(&candidate.support)?)?;
    let mut doc = load_or_init_prior_file(&path, &candidate.business_type)?;
    doc.priors.push(PromotedPrior {
        driver: candidate.driver.to_owned(),
        value: candidate.value,
        candidate_digest: Some(digest.clone()),
        support_ids: support_ids.clone(),
        cross_client_holdout_delta: Some(mean_delta),
        n_folds: Some(validation.n_folds),
    });
    write_yaml_file(&path, &doc)?;
    append_log(
        library,
        &format!(
            "- prior `{}` = {} for {} (contributors {}, approval {digest}, delta {mean_delta:+.4})",
            candidate.driver,
            candidate.value,
            candidate.business_type,
            support_ids.join(", ")
        ),
    )?;
    record_screen_findings(library, &digest, &approval, &findings)
}

/// Promote a practitioner-approved [`SkillCandidate`] into `library/skills/<name>`.
///
/// Captures the tree once so the digest, `allowed_files` check, confidentiality
/// screen and copied bytes all cover the exact same snapshot.
///
/// # Errors
///
/// Returns an error if the skill name is unsafe, links are present, approval
/// checks fail, the destination already exists or writing fails.
pub fn promote_skill(library: &Path, candidate: &SkillCandidate) -> Result<(), String> {
    let dest = safe_child(&library.join("skills"), &candidate.name)?;
    let tree = skill_tree(candidate)?;
    let digest = skill_candidate_digest(candidate, Some(&tree))?;
    let (approval, findings) = check_skill_approval(library, candidate, Some(&tree))?;
    let support_ids = record_workspace_ids(library, &resolved_support(&candidate.support)?)?;
    let parent = dest.parent().expect("skill dir has parent");
    path_err(parent, fs::create_dir_all(parent))?;
    path_err(&dest, fs::create_dir(&dest))?;
    for (relative, data) in &tree {
        let target = dest.join(relative);
        let target_parent = target.parent().expect("skill file has parent");
        path_err(target_parent, fs::create_dir_all(target_parent))?;
        path_err(&target, fs::write(&target, data))?;
    }
    append_log(
        library,
        &format!(
            "- skill `{}` for {} (contributors {}, approval {digest})",
            candidate.name,
            candidate.business_type,
            support_ids.join(", ")
        ),
    )?;
    record_screen_findings(library, &digest, &approval, &findings)
}

#[path = "portfolio_library_seed.rs"]
mod seed;

pub use seed::*;

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn write_atomic_text_replaces_and_preserves_on_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("record.yaml");
        write_atomic_text(&file, "first: 1\n").expect("initial write");
        write_atomic_text(&file, "second: 2\n").expect("atomic replace");
        assert_eq!(fs::read_to_string(&file).expect("read"), "second: 2\n");
        let names = |root: &Path| {
            let mut items: Vec<String> = fs::read_dir(root)
                .expect("read_dir")
                .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .collect();
            items.sort();
            items
        };
        assert_eq!(names(dir.path()), vec!["record.yaml"]);

        assert!(create_atomic_text(&file, "third: 3\n").is_err());
        assert_eq!(fs::read_to_string(&file).expect("read"), "second: 2\n");
        assert_eq!(names(dir.path()), vec!["record.yaml"]);

        let conflict = dir.path().join("conflict.yaml");
        fs::create_dir(&conflict).expect("mkdir");
        let sentinel = conflict.join("keep.txt");
        fs::write(&sentinel, "kept").expect("write sentinel");
        assert!(write_atomic_text(&conflict, "bad: 3\n").is_err());
        assert_eq!(
            fs::read_to_string(&sentinel).expect("read sentinel"),
            "kept"
        );
        assert_eq!(names(dir.path()), vec!["conflict.yaml", "record.yaml"]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode_file = dir.path().join("mode.yaml");
            fs::write(&mode_file, "a: 1\n").expect("seed mode file");
            fs::set_permissions(&mode_file, fs::Permissions::from_mode(0o644)).expect("chmod");
            write_atomic_text(&mode_file, "a: 2\n").expect("replace mode file");
            let mode = fs::symlink_metadata(&mode_file)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o644);
        }
    }
}
