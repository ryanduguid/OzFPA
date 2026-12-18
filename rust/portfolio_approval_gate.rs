// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! Confidentiality screening and practitioner approval verification gates.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::fs::OpenOptions;
use std::io;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;

use super::PromotionApproval;
use super::business_name;
use super::is_sha256_hex;
use super::normalised_business_name;
use super::path_err;
use super::prior_candidate_digest;
use super::refuse_link_if_exists;
use super::resolved_support;
use super::skill_candidate_digest;
use super::skill_tree;
use super::squash;
use super::workspace_id;
use crate::portfolio::PriorCandidate;
use crate::portfolio::SkillCandidate;
use crate::workspace_learning::saved_record;

static DOLLAR_AMOUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$ ?\d").expect("valid regex"));
static SENSITIVE_PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    vec![
        (
            "abn-like number",
            Regex::new(r"\b\d{2} ?\d{3} ?\d{3} ?\d{3}\b").expect("valid regex"),
        ),
        (
            "tfn-like number",
            Regex::new(r"\b\d{3} ?\d{3} ?\d{3}\b").expect("valid regex"),
        ),
        (
            "email address",
            Regex::new(r"[\w.+-]+@[\w-]+\.[\w.-]*\w").expect("valid regex"),
        ),
        (
            "australian phone number",
            Regex::new(r"(?:\+61[ -]?|\b0)[2-478](?:[ -]?\d){8}\b").expect("valid regex"),
        ),
        (
            "bank bsb or account number",
            Regex::new(concat!(
                r"(?i)\b\d{3}-\d{3}\b(?:[ -]?\d{6,10}\b)?|",
                r"\bacc(?:ount)?\.? ?(?:no\.?|number|#)? ?:? ?\d{6,10}\b",
            ))
            .expect("valid regex"),
        ),
    ]
});

fn narrative_without_code_fences(text: &str) -> String {
    let mut kept = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if !fenced {
            kept.push(line);
        }
    }
    kept.join("\n")
}

fn screen_entries(support: &[String], entries: &[(String, String)]) -> Result<Vec<String>, String> {
    let mut names = BTreeMap::new();
    for path in resolved_support(support)? {
        if let Some(name) = business_name(Path::new(&path))? {
            let norm = normalised_business_name(&name);
            if !norm.is_empty() {
                names.insert(workspace_id(Path::new(&path))?, norm);
            }
        }
    }
    let mut findings = BTreeSet::new();
    for (location, text) in entries {
        for (label, pattern) in &*SENSITIVE_PATTERNS {
            if pattern.is_match(text) {
                findings.insert(format!("{label} in {location}"));
            }
        }
        if DOLLAR_AMOUNT.is_match(&narrative_without_code_fences(text)) {
            findings.insert(format!("dollar amount in narrative in {location}"));
        }
        let squashed = squash(text);
        for (identifier, name) in &names {
            if squashed.contains(name.as_str()) {
                findings.insert(format!(
                    "business name of workspace {identifier} in {location}"
                ));
            }
        }
    }
    Ok(findings.into_iter().collect())
}

/// Screen a [`PriorCandidate`]'s support metadata for potential client-identifying patterns.
///
/// # Errors
///
/// Returns an error if workspace paths or profiles cannot be read safely.
pub fn screen_prior_candidate(candidate: &PriorCandidate) -> Result<Vec<String>, String> {
    let mut entries = Vec::with_capacity(candidate.support.len());
    for path in &candidate.support {
        let id = workspace_id(Path::new(path))?;
        entries.push((format!("support entry for workspace {id}"), path.clone()));
    }
    screen_entries(&candidate.support, &entries)
}

/// Screen a [`SkillCandidate`]'s captured files for potential client-identifying patterns.
///
/// # Errors
///
/// Returns an error if reading the skill tree or workspace profiles fails.
pub fn screen_skill_candidate(
    candidate: &SkillCandidate,
    tree: Option<&[(String, Vec<u8>)]>,
) -> Result<Vec<String>, String> {
    let owned;
    let files = match tree {
        Some(captured) => captured,
        None => {
            owned = skill_tree(candidate)?;
            &owned
        }
    };
    let entries: Vec<(String, String)> = files
        .iter()
        .map(|(rel, bytes)| (rel.clone(), String::from_utf8_lossy(bytes).into_owned()))
        .collect();
    screen_entries(&candidate.support, &entries)
}

/// Path where the recorded approval for `digest` lives inside `library`.
#[must_use]
pub fn approval_path(library: &Path, digest: &str) -> PathBuf {
    library.join("approvals").join(format!("{digest}.yaml"))
}

/// Load and verify the recorded [`PromotionApproval`] for `candidate_digest`, if present.
///
/// # Errors
///
/// Returns an error if the digest is invalid, the file is a symlink, unreadable or malformed,
/// or the recorded `candidate_digest` does not match the requested lookup digest.
pub fn load_promotion_approval(
    library: &Path,
    candidate_digest: &str,
) -> Result<Option<PromotionApproval>, String> {
    if !is_sha256_hex(candidate_digest) {
        return Err(format!(
            "candidate_digest must be a sha256 hex digest: {candidate_digest:?}"
        ));
    }
    let approvals_dir = library.join("approvals");
    if refuse_link_if_exists(&approvals_dir)?.is_none() {
        return Ok(None);
    }
    let path = approval_path(library, candidate_digest);
    let Some(meta) = refuse_link_if_exists(&path)? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Ok(None);
    }
    let text = path_err(&path, fs::read_to_string(&path))?;
    let raw: PromotionApproval = path_err(&path, saved_record(&text))?;
    let approval = raw.normalise()?;
    if approval.candidate_digest != candidate_digest {
        return Err(format!(
            "approval file {} records candidate digest {}, not the {candidate_digest} \
             it was read for: it approves a different candidate",
            path.file_name().and_then(|n| n.to_str()).unwrap_or(""),
            approval.candidate_digest
        ));
    }
    Ok(Some(approval))
}

/// Exclusively record one practitioner [`PromotionApproval`] inside `library`.
///
/// Fails if an approval for the same digest already exists.
///
/// # Errors
///
/// Returns an error if validation fails, the approval already exists or writing fails.
pub fn record_promotion_approval(
    library: &Path,
    approval: PromotionApproval,
) -> Result<PathBuf, String> {
    let approval = approval.normalise()?;
    let approvals_dir = library.join("approvals");
    refuse_link_if_exists(&approvals_dir)?;
    path_err(&approvals_dir, fs::create_dir_all(&approvals_dir))?;
    let path = approval_path(library, &approval.candidate_digest);
    refuse_link_if_exists(&path)?;
    let mut yaml = serde_json::to_string_pretty(&approval).map_err(|error| error.to_string())?;
    yaml.push('\n');
    let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(format!(
                "promotion approval already recorded: {}",
                path.display()
            ));
        }
        Err(error) => return path_err(&path, Err(error)),
    };
    path_err(&path, file.write_all(yaml.as_bytes()))?;
    Ok(path)
}

/// Stamp the observed screen findings into an already-verified approval file.
///
/// # Errors
///
/// Returns an error if `candidate_digest` is not a valid SHA-256 hex digest,
/// the target path is a symlink, or serialising or writing the approval file fails.
pub fn record_screen_findings(
    library: &Path,
    candidate_digest: &str,
    approval: &PromotionApproval,
    findings: &[String],
) -> Result<(), String> {
    if !is_sha256_hex(candidate_digest) {
        return Err(format!(
            "candidate_digest must be a sha256 hex digest: {candidate_digest:?}"
        ));
    }
    let approvals_dir = library.join("approvals");
    refuse_link_if_exists(&approvals_dir)?;
    let path = approval_path(library, candidate_digest);
    refuse_link_if_exists(&path)?;
    let mut updated = approval.clone();
    updated.confidentiality_review.automated_checks = findings.to_vec();
    let mut yaml = serde_json::to_string_pretty(&updated).map_err(|error| error.to_string())?;
    yaml.push('\n');
    fs::write(&path, yaml).map_err(|error| format!("{}: {error}", path.display()))
}

fn check_contributors(approval: &PromotionApproval, support: &[String]) -> Result<(), String> {
    let mut identifiers = BTreeSet::new();
    for path in support {
        identifiers.insert(workspace_id(Path::new(path))?);
    }
    let expected: Vec<String> = identifiers.into_iter().collect();
    if approval.contributing_workspaces != expected {
        return Err(format!(
            "approval contributing_workspaces do not match the candidate's support: \
             approved {:?}, candidate {:?}",
            approval.contributing_workspaces, expected
        ));
    }
    if support.len() < 2 {
        return Err("cross-client promotion needs at least two contributing workspaces".to_owned());
    }
    Ok(())
}

type BusinessNameGroups = (BTreeMap<String, Vec<String>>, Vec<String>);

fn group_support_by_business_name(support: &[String]) -> Result<BusinessNameGroups, String> {
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut unestablished = Vec::new();
    for path in support {
        let id = workspace_id(Path::new(path))?;
        match business_name(Path::new(path))? {
            Some(name) => {
                let norm = normalised_business_name(&name);
                if norm.is_empty() {
                    unestablished.push(id);
                } else {
                    grouped.entry(norm).or_default().push(id);
                }
            }
            None => unestablished.push(id),
        }
    }
    Ok((grouped, unestablished))
}

fn check_aliases(approval: &PromotionApproval, support: &[String]) -> Result<(), String> {
    let (grouped, unestablished) = group_support_by_business_name(support)?;
    let acknowledged: BTreeSet<&str> = approval
        .aliases_acknowledged
        .iter()
        .map(String::as_str)
        .collect();
    let reviewed = !approval.confidentiality_review.notes.trim().is_empty();
    let mut contributors = 0usize;
    let mut unresolved = Vec::new();
    for mut ids in grouped.into_values() {
        ids.sort();
        if ids.len() == 1 {
            contributors += 1;
        } else if reviewed && ids.iter().all(|id| acknowledged.contains(id.as_str())) {
            contributors += ids.len();
        } else {
            unresolved.push(ids);
            contributors += 1;
        }
    }
    if !unresolved.is_empty() {
        unresolved.sort();
        return Err(format!(
            "these workspaces hold the same business name, so they count as one \
             contributor: {unresolved:?}. Approving across them takes every one of \
             those ids in aliases_acknowledged and review notes saying why they are \
             separate clients."
        ));
    }
    if contributors < 2 {
        return Err(format!(
            "support establishes {contributors} distinct client(s), not two. \
             Workspaces with no business-profile heading establish none: {unestablished:?}"
        ));
    }
    Ok(())
}

fn check_unreviewed_findings(
    approval: &PromotionApproval,
    findings: &[String],
) -> Result<(), String> {
    let reviewed: BTreeSet<&str> = approval
        .confidentiality_review
        .automated_checks
        .iter()
        .map(String::as_str)
        .collect();
    let unreviewed: Vec<&str> = findings
        .iter()
        .map(String::as_str)
        .filter(|finding| !reviewed.contains(finding))
        .collect();
    if !unreviewed.is_empty() {
        return Err(format!(
            "confidentiality screen findings are not recorded as reviewed in the \
             approval: {unreviewed:?}"
        ));
    }
    Ok(())
}

/// Verify that a recorded [`PromotionApproval`] covers a [`PriorCandidate`].
///
/// # Errors
///
/// Returns an error if no approval exists or any scope, contributor, alias or
/// confidentiality-review gate fails.
pub fn check_prior_approval(
    library: &Path,
    candidate: &PriorCandidate,
) -> Result<(PromotionApproval, Vec<String>), String> {
    let digest = prior_candidate_digest(candidate)?;
    let approval = load_promotion_approval(library, &digest)?.ok_or_else(|| {
        format!(
            "no promotion approval recorded for candidate digest {digest}. \
             Record one with record_promotion_approval; mining and validation do not \
             authorise moving one client's information into another's work."
        )
    })?;
    if approval.scope.business_type != candidate.business_type {
        return Err(format!(
            "approval covers business type {:?}, candidate is {:?}",
            approval.scope.business_type, candidate.business_type
        ));
    }
    if approval.scope.driver.as_deref() != Some(candidate.driver) {
        return Err(format!(
            "approval covers driver {:?}, candidate is {:?}",
            approval.scope.driver, candidate.driver
        ));
    }
    let support = resolved_support(&candidate.support)?;
    check_contributors(&approval, &support)?;
    check_aliases(&approval, &support)?;
    let findings = screen_prior_candidate(candidate)?;
    check_unreviewed_findings(&approval, &findings)?;
    Ok((approval, findings))
}

fn check_allowed_skill_files(
    approval: &PromotionApproval,
    files: &[(String, Vec<u8>)],
) -> Result<(), String> {
    let allowed: BTreeSet<&str> = approval.allowed_files.iter().map(String::as_str).collect();
    let extra: Vec<&str> = files
        .iter()
        .map(|(rel, _)| rel.as_str())
        .filter(|rel| !allowed.contains(rel))
        .collect();
    if !extra.is_empty() {
        return Err(format!(
            "skill tree holds files the approval does not list in allowed_files: {extra:?}"
        ));
    }
    Ok(())
}

/// Verify that a recorded [`PromotionApproval`] covers a [`SkillCandidate`].
///
/// # Errors
///
/// Returns an error if no approval exists or any scope, contributor, alias,
/// `allowed_files` or confidentiality-review gate fails.
pub fn check_skill_approval(
    library: &Path,
    candidate: &SkillCandidate,
    tree: Option<&[(String, Vec<u8>)]>,
) -> Result<(PromotionApproval, Vec<String>), String> {
    let owned;
    let files = match tree {
        Some(captured) => captured,
        None => {
            owned = skill_tree(candidate)?;
            &owned
        }
    };
    let digest = skill_candidate_digest(candidate, Some(files))?;
    let approval = load_promotion_approval(library, &digest)?.ok_or_else(|| {
        format!(
            "no promotion approval recorded for candidate digest {digest}. \
             Record one with record_promotion_approval; mining and validation do not \
             authorise moving one client's information into another's work."
        )
    })?;
    if approval.scope.business_type != candidate.business_type {
        return Err(format!(
            "approval covers business type {:?}, candidate is {:?}",
            approval.scope.business_type, candidate.business_type
        ));
    }
    if approval.scope.skill.as_deref() != Some(candidate.name.as_str()) {
        return Err(format!(
            "approval covers skill {:?}, candidate is {:?}",
            approval.scope.skill, candidate.name
        ));
    }
    let support = resolved_support(&candidate.support)?;
    check_contributors(&approval, &support)?;
    check_aliases(&approval, &support)?;
    check_allowed_skill_files(&approval, files)?;
    let findings = screen_skill_candidate(candidate, Some(files))?;
    check_unreviewed_findings(&approval, &findings)?;
    Ok((approval, findings))
}
