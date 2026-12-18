// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! Shared portfolio library storage, promotion, seeding and withdrawal.
//!
//! Native Rust mirror of `pyfpa/portfolio/library.py`. Enforces the default-deny
//! practitioner approval boundary on both writes (promotion) and reads (seeding).

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;
use yaml_serde::Value;

use super::PriorCandidate;
use super::SkillCandidate;
use super::approval::canonical_path_string;
use super::approval::check_prior_approval;
use super::approval::check_skill_approval;
use super::approval::load_promotion_approval;
use super::approval::prior_candidate_digest;
use super::approval::prior_digest_for;
use super::approval::record_screen_findings;
use super::approval::refuse_link_if_exists;
use super::approval::resolved_support;
use super::approval::skill_candidate_digest;
use super::approval::skill_tree;
use super::approval::validation_is_attested;
use super::approval::workspace_id;
use super::client_root;
use super::validation::apply_override;
use super::validation::parse_driver_path;
use crate::load_config;
use crate::workspace_learning::saved_record;
use crate::workspace_storage;
use crate::workspace_storage::WorkspaceStorage;
use crate::workspace_yaml::saved_value;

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
struct PriorFile {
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
struct WorkspaceSeedsFile {
    schema_version: u32,
    seeds: Vec<WorkspaceSeed>,
}

#[derive(Serialize, Deserialize)]
struct LibrarySeedEntry {
    workspace_id: String,
    driver: String,
    candidate_digest: String,
    seeded_at: String,
}

#[derive(Serialize, Deserialize)]
struct LibrarySeedsFile {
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
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') {
        return Err(invalid());
    }
    refuse_link_if_exists(directory)?;
    let child = directory.join(name);
    refuse_link_if_exists(&child)?;
    let dir_resolved = client_root(directory).map_err(|error| error.to_string())?;
    let path_resolved = client_root(&child).map_err(|error| error.to_string())?;
    if path_resolved.parent() != Some(dir_resolved.as_path()) {
        return Err(invalid());
    }
    Ok(child)
}

fn append_log(library: &Path, line: &str) -> Result<(), String> {
    fs::create_dir_all(library).map_err(|error| format!("{}: {error}", library.display()))?;
    let log = library.join("library-log.md");
    let header = if log.exists() {
        ""
    } else {
        "# Library Log\n\n"
    };
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .map_err(|error| format!("{}: {error}", log.display()))?;
    writeln!(file, "{header}{line}").map_err(|error| format!("{}: {error}", log.display()))
}

fn write_yaml_file<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let mut text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    text.push('\n');
    fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))
}

fn load_workspace_paths(library: &Path) -> Result<BTreeMap<String, String>, String> {
    let path = library.join("provenance").join("workspaces.yaml");
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let doc: WorkspacesIndex =
        saved_record(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(doc.workspaces)
}

fn record_workspace_ids(library: &Path, paths: &[String]) -> Result<Vec<String>, String> {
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

fn read_yaml_paths(dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))? {
        let path = entry
            .map_err(|error| format!("{}: {error}", dir.display()))?
            .path();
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
        let text =
            fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let doc: PriorFile = if text.trim().is_empty() {
            PriorFile::default()
        } else {
            saved_record(&text).map_err(|error| format!("{}: {error}", path.display()))?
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
        for entry in fs::read_dir(&skills_dir)
            .map_err(|error| format!("{}: {error}", skills_dir.display()))?
        {
            let name = entry
                .map_err(|error| format!("{}: {error}", skills_dir.display()))?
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
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(PriorFile {
            business_type: business_type.to_owned(),
            priors: Vec::new(),
        });
    }
    saved_record(&text).map_err(|error| format!("{}: {error}", path.display()))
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
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    fs::create_dir(&dest).map_err(|error| format!("{}: {error}", dest.display()))?;
    for (relative, data) in &tree {
        let target = dest.join(relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        fs::write(&target, data).map_err(|error| format!("{}: {error}", target.display()))?;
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

fn seeding_refusal(
    library: &Path,
    business_type: &str,
    prior: &PromotedPrior,
    known: &BTreeMap<String, String>,
) -> Result<Option<String>, String> {
    let Some(digest) = prior.candidate_digest.as_deref().filter(|d| !d.is_empty()) else {
        return Ok(Some(
            "no candidate digest, so no approval can cover it".to_owned(),
        ));
    };
    let missing: Vec<&str> = prior
        .support_ids
        .iter()
        .map(String::as_str)
        .filter(|id| !known.contains_key(*id))
        .collect();
    if prior.support_ids.is_empty() || !missing.is_empty() {
        let detail = if missing.is_empty() {
            "none recorded".to_owned()
        } else {
            format!("{missing:?}")
        };
        return Ok(Some(format!(
            "support ids are not in the provenance map: {detail}"
        )));
    }
    let support: Vec<String> = prior
        .support_ids
        .iter()
        .filter_map(|id| known.get(id).cloned())
        .collect();
    let recomputed = prior_digest_for(business_type, &prior.driver, prior.value, &support)?;
    if recomputed != digest {
        return Ok(Some(format!(
            "the entry digests to {recomputed}, not the recorded {digest}: \
             it was edited after promotion"
        )));
    }
    if load_promotion_approval(library, digest)?.is_none() {
        return Ok(Some(format!("approval {digest} is not in the library")));
    }
    Ok(None)
}

fn write_workspace_seeds(company_root: &Path, seeds: &[WorkspaceSeed]) -> Result<String, String> {
    let (storage, _) = WorkspaceStorage::create(company_root).map_err(|error| error.to_string())?;
    let _lock = storage.lock().map_err(|error| error.to_string())?;
    let existing = match workspace_storage::read(&storage.memory, &[], "library-seeds.yaml")
        .map_err(|error| format!("library-seeds.yaml: {error}"))?
    {
        Some(text) if !text.trim().is_empty() => saved_record::<WorkspaceSeedsFile>(&text)?,
        _ => WorkspaceSeedsFile {
            schema_version: 1,
            seeds: Vec::new(),
        },
    };
    let mut updated = existing;
    updated.seeds.extend_from_slice(seeds);
    let mut yaml = serde_json::to_string_pretty(&updated).map_err(|error| error.to_string())?;
    yaml.push('\n');
    workspace_storage::write(
        &storage.memory,
        company_root,
        &[],
        "library-seeds.yaml",
        &yaml,
        true,
    )
    .map_err(|error| format!("library-seeds.yaml: {error}"))?;
    canonical_path_string(company_root)
}

fn write_library_seeds(
    library: &Path,
    workspace_canonical: &str,
    seeds: &[WorkspaceSeed],
    seeded_at: &str,
) -> Result<(), String> {
    let mut ids = record_workspace_ids(library, &[workspace_canonical.to_owned()])?;
    let workspace_id = ids.remove(0);
    let path = library.join("provenance").join("seeds.yaml");
    let mut doc = if path.is_file() {
        let text =
            fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        if text.trim().is_empty() {
            LibrarySeedsFile {
                schema_version: 1,
                seeds: Vec::new(),
            }
        } else {
            saved_record(&text).map_err(|error| format!("{}: {error}", path.display()))?
        }
    } else {
        LibrarySeedsFile {
            schema_version: 1,
            seeds: Vec::new(),
        }
    };
    for seed in seeds {
        doc.seeds.push(LibrarySeedEntry {
            workspace_id: workspace_id.clone(),
            driver: seed.driver.clone(),
            candidate_digest: seed.candidate_digest.clone(),
            seeded_at: seeded_at.to_owned(),
        });
    }
    write_yaml_file(&path, &doc)
}

fn apply_verified_priors(
    library: &Path,
    priors: &[PromotedPrior],
    config_yaml: &str,
    seeded_at: &str,
) -> Result<(String, Vec<WorkspaceSeed>), String> {
    let mut data: Value = saved_value(config_yaml)?;
    let mut seeds = Vec::with_capacity(priors.len());
    let library_str = library.to_string_lossy().into_owned();
    for prior in priors {
        let path = parse_driver_path(&prior.driver)?;
        apply_override(&mut data, &path, prior.value)
            .ok_or_else(|| format!("cannot apply override path {:?}", prior.driver))?;
        let digest = prior.candidate_digest.clone().unwrap_or_default();
        seeds.push(WorkspaceSeed {
            library: library_str.clone(),
            driver: prior.driver.clone(),
            value: prior.value,
            candidate_digest: digest,
            seeded_at: seeded_at.to_owned(),
        });
    }
    let rendered = yaml_serde::to_string(&data).map_err(|error| error.to_string())?;
    let _validated = load_config(&rendered)?;
    Ok((rendered, seeds))
}

/// Apply promoted priors for `business_type` to a starting entity config YAML.
///
/// Re-verifies every prior's digest and approval before applying, validates the
/// resulting config with [`load_config`], and records provenance in both
/// `<company_root>/.fpa/library-seeds.yaml` and `<library>/provenance/seeds.yaml`.
///
/// # Errors
///
/// Returns an error if any prior fails digest or approval verification, an
/// override path does not fit the config, the seeded config is invalid or
/// writing provenance fails.
pub fn seed_from_library(
    library: &Path,
    business_type: &str,
    config_yaml: &str,
    company_root: &Path,
    seeded_at: &str,
) -> Result<SeededConfig, String> {
    let lib = load_library(library)?;
    let priors = lib
        .priors
        .get(business_type)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if !priors.is_empty() {
        let known = load_workspace_paths(library)?;
        let mut refused = Vec::new();
        for prior in priors {
            if let Some(reason) = seeding_refusal(library, business_type, prior, &known)? {
                refused.push(format!("{}: {reason}", prior.driver));
            }
        }
        if !refused.is_empty() {
            return Err(format!(
                "these library priors cannot seed a client: {refused:?}"
            ));
        }
    }
    let (rendered, seeds) = apply_verified_priors(library, priors, config_yaml, seeded_at)?;
    if !seeds.is_empty() {
        let workspace_canonical = write_workspace_seeds(company_root, &seeds)?;
        write_library_seeds(library, &workspace_canonical, &seeds, seeded_at)?;
    }
    Ok(SeededConfig {
        config_yaml: rendered,
        seeds,
    })
}

fn load_seeded_workspace_ids(
    library: &Path,
    candidate_digest: &str,
) -> Result<Vec<String>, String> {
    let seeds_path = library.join("provenance").join("seeds.yaml");
    let entries = if seeds_path.is_file() {
        let text = fs::read_to_string(&seeds_path)
            .map_err(|error| format!("{}: {error}", seeds_path.display()))?;
        if text.trim().is_empty() {
            Vec::new()
        } else {
            saved_record::<LibrarySeedsFile>(&text)
                .map_err(|error| format!("{}: {error}", seeds_path.display()))?
                .seeds
        }
    } else {
        Vec::new()
    };
    let mut seen = BTreeSet::new();
    let mut identifiers = Vec::new();
    for entry in entries {
        if entry.candidate_digest == candidate_digest && seen.insert(entry.workspace_id.clone()) {
            identifiers.push(entry.workspace_id);
        }
    }
    Ok(identifiers)
}

fn remove_prior_entries(library: &Path, candidate_digest: &str) -> Result<usize, String> {
    let mut removed = 0usize;
    for path in read_yaml_paths(&library.join("priors"))? {
        let text =
            fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        if text.trim().is_empty() {
            continue;
        }
        let mut doc: PriorFile =
            saved_record(&text).map_err(|error| format!("{}: {error}", path.display()))?;
        let before = doc.priors.len();
        doc.priors
            .retain(|prior| prior.candidate_digest.as_deref() != Some(candidate_digest));
        if doc.priors.len() != before {
            removed += before - doc.priors.len();
            write_yaml_file(&path, &doc)?;
        }
    }
    Ok(removed)
}

/// Remove a promoted prior by `candidate_digest` from `library` and report seeded workspaces.
///
/// Client workspaces are never modified; the returned paths identify where the
/// withdrawn prior was previously seeded.
///
/// # Errors
///
/// Returns an error if no promoted prior matches `candidate_digest` or files
/// cannot be read or written.
pub fn withdraw_prior(library: &Path, candidate_digest: &str) -> Result<Vec<String>, String> {
    if remove_prior_entries(library, candidate_digest)? == 0 {
        return Err(format!(
            "no promoted prior with candidate digest {candidate_digest}"
        ));
    }
    let identifiers = load_seeded_workspace_ids(library, candidate_digest)?;
    let known = load_workspace_paths(library)?;
    let seeded: Vec<String> = identifiers
        .iter()
        .filter_map(|id| known.get(id).cloned())
        .collect();
    let unresolved: Vec<&str> = identifiers
        .iter()
        .filter(|id| !known.contains_key(*id))
        .map(String::as_str)
        .collect();
    let id_summary = if identifiers.is_empty() {
        "none recorded".to_owned()
    } else {
        identifiers.join(", ")
    };
    let unresolved_note = if unresolved.is_empty() {
        String::new()
    } else {
        format!(", unresolved {unresolved:?}")
    };
    let note = format!(
        "- withdrawn prior {candidate_digest} (seeded workspaces {id_summary}{unresolved_note}; \
         derived artefacts in those workspaces are untouched)"
    );
    append_log(library, &note)?;
    Ok(seeded)
}
