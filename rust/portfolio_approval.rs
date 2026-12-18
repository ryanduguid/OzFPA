// Copyright 2026 Ryan Duguid
// SPDX-License-Identifier: Apache-2.0

//! Default-deny approval boundary for cross-client promotion and reuse.
//!
//! Native Rust mirror of `pyfpa/portfolio/approval.py`. Promotion proceeds only
//! against a practitioner-recorded approval bound to the candidate's SHA-256
//! digest.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::fs::OpenOptions;
use std::io;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;
use sha2::Sha256;

use super::PriorCandidate;
use super::SkillCandidate;
use super::client_root;
use crate::python_text::float_text;
use crate::workspace_learning::saved_record;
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
    if trimmed.len() != 10 || NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").is_err() {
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

pub(crate) fn canonical_path_string(path: &Path) -> Result<String, String> {
    let resolved = client_root(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let text = resolved.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return Ok(format!(r"\\{unc}"));
        }
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            return Ok(stripped.to_owned());
        }
    }
    Ok(text.into_owned())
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
    let Some(text) = workspace_storage::read(&storage.memory, &[], "business-profile.md")
        .map_err(|error| format!("business-profile.md: {error}"))?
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

fn squash(text: &str) -> String {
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
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn walk_skill_tree(
    root: &Path,
    current: &Path,
    entries: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    for entry in fs::read_dir(current).map_err(|error| format!("{}: {error}", current.display()))? {
        let path = entry
            .map_err(|error| format!("{}: {error}", current.display()))?
            .path();
        let meta = refuse_link(&path)?;
        if meta.is_dir() {
            walk_skill_tree(root, &path, entries)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let posix = rel
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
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
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let raw: PromotionApproval =
        saved_record(&text).map_err(|error| format!("{}: {error}", path.display()))?;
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
    fs::create_dir_all(&approvals_dir)
        .map_err(|error| format!("{}: {error}", approvals_dir.display()))?;
    let path = approval_path(library, &approval.candidate_digest);
    refuse_link_if_exists(&path)?;
    let mut yaml = serde_json::to_string_pretty(&approval).map_err(|error| error.to_string())?;
    yaml.push('\n');
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                format!("promotion approval already recorded: {}", path.display())
            } else {
                format!("{}: {error}", path.display())
            }
        })?;
    file.write_all(yaml.as_bytes())
        .map_err(|error| format!("{}: {error}", path.display()))?;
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
