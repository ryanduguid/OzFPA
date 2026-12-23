// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! Default-deny approval boundary for cross-client promotion and reuse.
//!
//! Native Rust mirror of `pyfpa/portfolio/approval.py`. Promotion proceeds only
//! against a practitioner-recorded approval bound to the candidate's SHA-256
//! digest.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;
use sha2::Sha256;

use super::PriorCandidate;
use super::SkillCandidate;
use super::client_root;
use crate::python_text::{date_fields, float_text};
use crate::workspace_storage;
use crate::workspace_storage::WorkspaceStorage;

/// Fixed practitioner acknowledgement recorded on every promotion approval.
pub const APPROVAL_STATEMENT: &str = "This record is an acknowledgement recorded by the \
    practitioner. It is not authentication, and it is not legal proof that the client \
    consented to its information being used in another client's work.";

/// Truncated SHA-256 hex length for opaque workspace identifiers.
pub const WORKSPACE_ID_LENGTH: usize = 16;

const ENTITY_SUFFIXES: &[&str] = &[
    "pty",
    "ltd",
    "limited",
    "proprietary",
    "inc",
    "incorporated",
    "nl",
    "co",
];

static ATTESTATION_KEY: LazyLock<[u8; 32]> = LazyLock::new(|| {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).expect("OS CSPRNG available for attestation key");
    key
});

static NON_ALNUM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^0-9a-z]+").expect("valid regex"));
static BRACKETED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[(\[][^)\]]*[)\]]").expect("valid regex"));

/// Human confidentiality review recorded inside a [`PromotionApproval`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfidentialityReview {
    /// Practitioner who completed the confidentiality review.
    pub reviewer: String,
    /// Review date in `YYYY-MM-DD` ISO format.
    pub reviewed_on: String,
    /// Free-text review notes explaining alias or screening decisions.
    #[serde(default)]
    pub notes: String,
    /// Automated screening findings explicitly reviewed and acknowledged.
    #[serde(default)]
    pub automated_checks: Vec<String>,
}

/// Narrow target scope covered by one [`PromotionApproval`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalScope {
    /// Target business type covered by the approval.
    pub business_type: String,
    /// Optional driver path for a prior promotion (mutually exclusive with `skill`).
    #[serde(default)]
    pub driver: Option<String>,
    /// Optional skill name for a skill promotion (mutually exclusive with `driver`).
    #[serde(default)]
    pub skill: Option<String>,
}

/// Practitioner-recorded approval for one cross-client promotion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionApproval {
    /// Stated purpose for promoting the candidate across clients.
    pub purpose: String,
    /// Target business type and driver or skill covered by the approval.
    pub scope: ApprovalScope,
    /// Canonical or opaque workspace identifiers of contributing clients.
    pub contributing_workspaces: Vec<String>,
    /// Engagement or authority reference for cross-client reuse.
    pub authorisation_reference: String,
    /// Lowercase SHA-256 hex digest binding the approval to one candidate.
    pub candidate_digest: String,
    /// Human confidentiality review record.
    pub confidentiality_review: ConfidentialityReview,
    /// Practitioner who recorded the approval.
    pub approved_by: String,
    /// Timestamp or date when approval was recorded.
    pub approved_at: String,
    /// Relative paths approved for a skill promotion.
    #[serde(default)]
    pub allowed_files: Vec<String>,
    /// Workspace IDs acknowledged as distinct clients despite matching names.
    #[serde(default)]
    pub aliases_acknowledged: Vec<String>,
    /// Fixed acknowledgement statement; rejected if altered.
    #[serde(default = "default_approval_statement")]
    pub statement: String,
}

fn default_approval_statement() -> String {
    APPROVAL_STATEMENT.to_owned()
}

impl PromotionApproval {
    /// Validate and normalise every field of this promotion approval.
    ///
    /// # Errors
    ///
    /// Returns an error if any required field is blank, `reviewed_on` is not an
    /// ISO date, `scope` does not name exactly one of `driver` or `skill`,
    /// `candidate_digest` is not a 64-character lowercase SHA-256 hex string,
    /// `contributing_workspaces` is empty, or `statement` was altered.
    pub fn normalise(mut self) -> Result<Self, String> {
        require_non_blank(&self.purpose, "purpose")?;
        require_non_blank(&self.scope.business_type, "business_type")?;
        require_non_blank(&self.authorisation_reference, "authorisation_reference")?;
        require_non_blank(&self.approved_by, "approved_by")?;
        require_non_blank(&self.approved_at, "approved_at")?;
        require_non_blank(&self.confidentiality_review.reviewer, "reviewer")?;
        self.confidentiality_review.reviewed_on =
            validate_iso_date(&self.confidentiality_review.reviewed_on)?;
        if self.scope.driver.is_some() == self.scope.skill.is_some() {
            return Err("approval scope names exactly one of driver or skill".to_owned());
        }
        if !is_sha256_hex(&self.candidate_digest) {
            return Err(format!(
                "candidate_digest must be a sha256 hex digest: {:?}",
                self.candidate_digest
            ));
        }
        self.contributing_workspaces = normalise_workspace_ids(&self.contributing_workspaces)?;
        if self.statement != APPROVAL_STATEMENT {
            return Err(
                "statement is fixed text and must not be edited; it records that \
                 the approval is an acknowledgement, not legal clearance"
                    .to_owned(),
            );
        }
        Ok(self)
    }
}

fn require_non_blank(value: &str, field: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        Err(format!("promotion approval requires {field}"))
    } else {
        Ok(())
    }
}

fn validate_iso_date(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let space_before_hyphen = trimmed
        .split('-')
        .any(|part| part.ends_with(char::is_whitespace));
    if trimmed.len() != 10 || space_before_hyphen || date_fields(trimmed).is_err() {
        return Err(format!("reviewed_on must be an ISO date: {raw:?}"));
    }
    Ok(trimmed.to_owned())
}

fn is_lower_hex(text: &str, expected_len: usize) -> bool {
    text.len() == expected_len
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn is_sha256_hex(text: &str) -> bool {
    is_lower_hex(text, 64)
}

fn is_workspace_id(text: &str) -> bool {
    is_lower_hex(text, WORKSPACE_ID_LENGTH)
}

fn normalise_workspace_ids(entries: &[String]) -> Result<Vec<String>, String> {
    if entries.is_empty() {
        return Err("promotion approval requires contributing_workspaces".to_owned());
    }
    let mut ids = BTreeSet::new();
    for entry in entries {
        if is_workspace_id(entry) {
            ids.insert(entry.clone());
        } else {
            ids.insert(workspace_id(Path::new(entry))?);
        }
    }
    Ok(ids.into_iter().collect())
}

pub(crate) fn path_err<T, E: std::fmt::Display>(
    path: &Path,
    res: Result<T, E>,
) -> Result<T, String> {
    res.map_err(|error| format!("{}: {error}", path.display()))
}

pub(crate) fn named_err<T, E: std::fmt::Display>(
    name: &str,
    res: Result<T, E>,
) -> Result<T, String> {
    res.map_err(|error| format!("{name}: {error}"))
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn strip_windows_prefix(text: &str) -> String {
    if let Some(unc) = text.strip_prefix("\\\\?\\UNC\\") {
        return format!("\\\\{unc}");
    }
    if let Some(stripped) = text.strip_prefix("\\\\?\\") {
        return stripped.to_owned();
    }
    text.to_owned()
}

pub(crate) fn canonical_path_string(path: &Path) -> Result<String, String> {
    let resolved = path_err(path, client_root(path))?;
    let text = resolved.to_string_lossy();
    #[cfg(windows)]
    {
        Ok(strip_windows_prefix(&text))
    }
    #[cfg(not(windows))]
    {
        Ok(text.into_owned())
    }
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Opaque identifier for a client workspace: truncated SHA-256 of its resolved path.
///
/// # Errors
///
/// Returns an error if the workspace path cannot be resolved.
pub fn workspace_id(path: &Path) -> Result<String, String> {
    let canonical = canonical_path_string(path)?;
    let hex = hex_digest(&Sha256::digest(canonical.as_bytes()));
    Ok(hex[..WORKSPACE_ID_LENGTH].to_owned())
}

/// Candidate support resolved to a sorted, deduplicated list of canonical paths.
///
/// # Errors
///
/// Returns an error if any support path cannot be resolved.
pub fn resolved_support(support: &[String]) -> Result<Vec<String>, String> {
    let mut set = BTreeSet::new();
    for entry in support {
        set.insert(canonical_path_string(Path::new(entry))?);
    }
    Ok(set.into_iter().collect())
}

/// Business name from `<workspace>/.fpa/business-profile.md`'s first heading.
///
/// Returns `Ok(None)` when the workspace has no profile or heading.
///
/// # Errors
///
/// Returns an error when the workspace contains unsafe symlinks or unreadable files.
pub fn business_name(workspace: &Path) -> Result<Option<String>, String> {
    let Some(storage) = WorkspaceStorage::open(workspace).map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    let Some(text) = named_err(
        "business-profile.md",
        workspace_storage::read(&storage.memory, &[], "business-profile.md"),
    )?
    else {
        return Ok(None);
    };
    for line in text.lines() {
        if line.starts_with('#') {
            let trimmed = line.trim_start_matches('#').trim();
            let heading = trimmed
                .strip_suffix(" Business Profile")
                .unwrap_or(trimmed)
                .trim();
            return Ok((!heading.is_empty()).then(|| heading.to_owned()));
        }
    }
    Ok(None)
}

pub(super) fn squash(text: &str) -> String {
    NON_ALNUM
        .replace_all(&text.to_lowercase(), " ")
        .into_owned()
}

/// Reduce a business name to its identifying words, dropping punctuation,
/// bracketed qualifiers and trailing entity suffixes.
#[must_use]
pub fn normalised_business_name(name: &str) -> String {
    let stripped = BRACKETED.replace_all(name, " ");
    let squashed = squash(&stripped);
    let mut tokens: Vec<&str> = squashed.split_whitespace().collect();
    while tokens
        .last()
        .is_some_and(|token| ENTITY_SUFFIXES.contains(token))
    {
        tokens.pop();
    }
    tokens.join(" ")
}

pub(super) fn is_link_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse = false;
    meta.file_type().is_symlink() || reparse
}

pub(super) fn refuse_link(path: &Path) -> Result<fs::Metadata, String> {
    let meta =
        fs::symlink_metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if is_link_or_reparse(&meta) {
        return Err(format!(
            "path must not contain a link or reparse point: {}",
            path.display()
        ));
    }
    Ok(meta)
}

pub(super) fn refuse_link_if_exists(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_link_or_reparse(&meta) {
                return Err(format!(
                    "path must not contain a link or reparse point: {}",
                    path.display()
                ));
            }
            Ok(Some(meta))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => path_err(path, Err(error)),
    }
}

fn walk_skill_tree(
    root: &Path,
    current: &Path,
    entries: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    for entry in path_err(current, fs::read_dir(current))? {
        let path = path_err(current, entry)?.path();
        let meta = refuse_link(&path)?;
        if meta.is_dir() {
            walk_skill_tree(root, &path, entries)?;
        } else {
            let rel = path_err(&path, path.strip_prefix(root))?;
            let posix = rel
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let bytes = path_err(&path, fs::read(&path))?;
            entries.push((posix, bytes));
        }
    }
    Ok(())
}

/// Capture every regular file under `candidate.source` once, sorted by relative POSIX path.
///
/// Refuses any symlink, junction or other reparse point anywhere in the tree.
///
/// # Errors
///
/// Returns an error if the root or any descendant is a link or unreadable.
pub fn skill_tree(candidate: &SkillCandidate) -> Result<Vec<(String, Vec<u8>)>, String> {
    refuse_link(&candidate.source)?;
    let mut tree = Vec::new();
    walk_skill_tree(&candidate.source, &candidate.source, &mut tree)?;
    tree.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(tree)
}

fn python_float_repr(value: f64) -> String {
    if value.is_nan() {
        "nan".to_owned()
    } else if value.is_infinite() {
        if value.is_sign_negative() {
            "-inf".to_owned()
        } else {
            "inf".to_owned()
        }
    } else {
        float_text(value)
    }
}

/// Deterministic SHA-256 digest over a prior's business type, driver, value and resolved support.
///
/// # Errors
///
/// Returns an error if `value` is non-finite or any support path cannot be resolved.
pub fn prior_digest_for(
    business_type: &str,
    driver: &str,
    value: f64,
    support: &[String],
) -> Result<String, String> {
    if !value.is_finite() {
        return Err("prior value must be finite".to_owned());
    }
    let mut parts = vec![
        "prior".to_owned(),
        business_type.to_owned(),
        driver.to_owned(),
        float_text(value),
    ];
    parts.extend(resolved_support(support)?);
    Ok(hex_digest(&Sha256::digest(parts.join("\n").as_bytes())))
}

/// Deterministic SHA-256 digest for a [`PriorCandidate`].
///
/// # Errors
///
/// Returns an error if any support path cannot be resolved.
pub fn prior_candidate_digest(candidate: &PriorCandidate) -> Result<String, String> {
    prior_digest_for(
        &candidate.business_type,
        candidate.driver,
        candidate.value,
        &candidate.support,
    )
}

/// Deterministic SHA-256 digest for a [`SkillCandidate`] and its captured file tree.
///
/// # Errors
///
/// Returns an error if reading the skill tree fails.
pub fn skill_candidate_digest(
    candidate: &SkillCandidate,
    tree: Option<&[(String, Vec<u8>)]>,
) -> Result<String, String> {
    let owned;
    let files = match tree {
        Some(captured) => captured,
        None => {
            owned = skill_tree(candidate)?;
            &owned
        }
    };
    let mut hasher = Sha256::new();
    hasher.update(format!("skill\n{}\n{}\n", candidate.business_type, candidate.name).as_bytes());
    for (relative, data) in files {
        hasher.update(format!("{relative}\n{}\n", data.len()).as_bytes());
        hasher.update(data);
    }
    Ok(hex_digest(&hasher.finalize()))
}

fn hmac_sha256_hex(key: &[u8; 32], message: &[u8]) -> String {
    const BLOCK: usize = 64;
    let mut key_block = [0u8; BLOCK];
    key_block[..32].copy_from_slice(key);
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for index in 0..BLOCK {
        ipad[index] ^= key_block[index];
        opad[index] ^= key_block[index];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    hex_digest(&outer.finalize())
}

fn ct_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Stamp a cross-client validation run with this process's ephemeral HMAC key.
#[must_use]
pub fn attest_validation(candidate_digest: &str, n_folds: usize, mean_delta: f64) -> String {
    let payload = format!(
        "{candidate_digest}\n{n_folds}\n{}",
        python_float_repr(mean_delta)
    );
    hmac_sha256_hex(&ATTESTATION_KEY, payload.as_bytes())
}

/// Report whether `attestation` matches this process's stamp for those validation facts.
#[must_use]
pub fn validation_is_attested(
    candidate_digest: &str,
    n_folds: usize,
    mean_delta: f64,
    attestation: &str,
) -> bool {
    let expected = attest_validation(candidate_digest, n_folds, mean_delta);
    ct_eq(expected.as_bytes(), attestation.as_bytes())
}

#[path = "portfolio_approval_gate.rs"]
mod gate;

pub use gate::*;

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn strip_windows_prefix_and_error_helpers_cover_all_branches() {
        assert_eq!(
            strip_windows_prefix("\\\\?\\UNC\\srv\\share"),
            "\\\\srv\\share"
        );
        assert_eq!(strip_windows_prefix("\\\\?\\C:\\work"), "C:\\work");
        assert_eq!(strip_windows_prefix("/tmp/work"), "/tmp/work");
        assert!(path_err(Path::new("a"), Err::<(), _>("fail")).is_err());
        assert!(named_err("b", Err::<(), _>("fail")).is_err());
    }

    #[test]
    fn reviewed_on_keeps_its_accepted_dates_and_refusals() {
        for good in [
            "2026-01-01",
            "+2026-4-29",
            "+026-01-01",
            "-026-01-01",
            "2026- 1-01",
            "2026-01- 1",
            "2026-\t1-01",
            "0000-01-01",
        ] {
            assert_eq!(validate_iso_date(&format!(" {good}\n")).unwrap(), good);
        }
        for bad in [
            "2026-1-1",
            "+2026-1-1",
            "2026-02-29",
            "2026 -1-01",
            "2026/01/01",
            "",
        ] {
            assert!(validate_iso_date(bad).is_err(), "{bad:?}");
        }
    }
}
