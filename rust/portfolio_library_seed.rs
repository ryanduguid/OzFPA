// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! Seeding validated priors into client workspaces and withdrawing promoted priors.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use yaml_serde::Value;

use super::LibrarySeedEntry;
use super::LibrarySeedsFile;
use super::PriorFile;
use super::PromotedPrior;
use super::SeededConfig;
use super::WorkspaceSeed;
use super::WorkspaceSeedsFile;
use super::append_log;
use super::load_library;
use super::load_workspace_paths;
use super::read_yaml_paths;
use super::record_workspace_ids;
use super::write_yaml_file;
use crate::load_config;
use crate::portfolio::approval::canonical_path_string;
use crate::portfolio::approval::load_promotion_approval;
use crate::portfolio::approval::named_err;
use crate::portfolio::approval::path_err;
use crate::portfolio::approval::prior_digest_for;
use crate::portfolio::validation::apply_override;
use crate::portfolio::validation::parse_driver_path;
use crate::workspace_learning::saved_record;
use crate::workspace_storage;
use crate::workspace_storage::WorkspaceStorage;
use crate::workspace_yaml::saved_value;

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
    let existing = match named_err(
        "library-seeds.yaml",
        workspace_storage::read(&storage.memory, &[], "library-seeds.yaml"),
    )? {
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
    named_err(
        "library-seeds.yaml",
        workspace_storage::write(
            &storage.memory,
            company_root,
            &[],
            "library-seeds.yaml",
            &yaml,
            true,
        ),
    )?;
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
        let text = path_err(&path, fs::read_to_string(&path))?;
        if text.trim().is_empty() {
            LibrarySeedsFile {
                schema_version: 1,
                seeds: Vec::new(),
            }
        } else {
            path_err(&path, saved_record(&text))?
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
        let text = path_err(&seeds_path, fs::read_to_string(&seeds_path))?;
        if text.trim().is_empty() {
            Vec::new()
        } else {
            path_err(&seeds_path, saved_record::<LibrarySeedsFile>(&text))?.seeds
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
        let text = path_err(&path, fs::read_to_string(&path))?;
        if text.trim().is_empty() {
            continue;
        }
        let mut doc: PriorFile = path_err(&path, saved_record(&text))?;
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
