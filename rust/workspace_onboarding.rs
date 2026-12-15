//! Render the profile and architecture approval gate from an intake snapshot.

use std::{fmt::Write, io, path::PathBuf};

use serde::Serialize;

use crate::{
    CompanyWorkspace,
    inputs::space,
    workspace_admin::{MEMORY, print_error},
    workspace_intake::IntakeFact,
    workspace_storage as storage,
};

const PROFILE: &str = "business-profile.md";
const PROPOSAL: &str = "initial-model-architecture.md";
const HEADINGS: &[(&str, &str)] = &[
    ("business", "Business Model And Revenue"),
    ("cash_cycle", "Cash Cycle And Seasonality"),
    ("finance_structure", "Entity, Financing, And Data Structure"),
    ("planning", "Planning Cadence And CFO Priorities"),
];

/// The proposed workspace architecture and its checks for human review.
#[derive(Debug, Default)]
pub struct ArchitectureProposal {
    pub summary: String,
    pub connectors: Vec<String>,
    pub model_components: Vec<String>,
    pub generated_skills: Vec<String>,
    pub validation_checks: Vec<String>,
    pub risks: Vec<String>,
}

/// Locations of the published onboarding documents.
#[derive(Debug, Serialize)]
pub struct OnboardingOutputs {
    pub profile_path: PathBuf,
    pub proposal_path: PathBuf,
}

pub(crate) fn render_profile(business: &str, facts: &[IntakeFact]) -> String {
    let mut out = format!(
        "# {business} Business Profile\n\n> Generated from `.fpa/intake.md`. Update the intake when facts change.\n\n"
    );
    let is_other = |topic: &str| !HEADINGS.iter().any(|(known, _)| *known == topic);
    for (topic, heading) in HEADINGS.iter().copied().chain(
        facts
            .iter()
            .any(|fact| is_other(&fact.topic))
            .then_some(("", "Other Context")),
    ) {
        writeln!(out, "## {heading}\n").expect("write to String");
        let start = out.len();
        for fact in facts.iter().filter(|fact| {
            if topic.is_empty() {
                is_other(&fact.topic)
            } else {
                topic == fact.topic
            }
        }) {
            let sources = if fact.sources.is_empty() {
                fact.source_type.clone()
            } else {
                fact.sources.join(", ")
            };
            writeln!(
                out,
                "- **{}** {} _(status: {}; confidence: {:.0}%; source: {sources})_",
                fact.question,
                fact.answer,
                fact.status,
                fact.confidence * 100.,
            )
            .expect("write to String");
        }
        if out.len() == start {
            out.push_str("- Not yet known.\n");
        }
        out.push('\n');
    }
    out.truncate(out.trim_end_matches(space).len());
    out.push('\n');
    out
}

fn seeded_profile(text: &str) -> bool {
    text.lines()
        .next()
        .and_then(|title| title.strip_prefix("# ")?.strip_suffix(" Business Profile"))
        .filter(|name| !name.is_empty())
        .is_some_and(|name| {
            render_profile(name, &[]) == text.replace("\r\n", "\n").replace('\r', "\n")
        })
}

fn bullets(out: &mut String, lines: impl IntoIterator<Item = impl AsRef<str>>, if_empty: &str) {
    let start = out.len();
    for line in lines {
        writeln!(out, "- {}", line.as_ref()).expect("write to String");
    }
    if out.len() == start {
        writeln!(out, "- {if_empty}").expect("write to String");
    }
    out.push('\n');
}

fn render_proposal_sections(out: &mut String, proposal: &ArchitectureProposal) {
    for (heading, items, if_empty) in [
        (
            "Proposed Connectors",
            &proposal.connectors,
            "None proposed.",
        ),
        (
            "Proposed Model Components",
            &proposal.model_components,
            "None proposed.",
        ),
        (
            "Proposed Generated Skills",
            &proposal.generated_skills,
            "None proposed.",
        ),
        (
            "Risks And Judgment Areas",
            &proposal.risks,
            "No additional risks recorded.",
        ),
        (
            "Validation Checks",
            &proposal.validation_checks,
            "None proposed.",
        ),
    ] {
        writeln!(out, "## {heading}\n").expect("write to String");
        bullets(out, items, if_empty);
    }
}

fn render_proposal(facts: &[IntakeFact], proposal: &ArchitectureProposal) -> String {
    let mut out = format!(
        "# Initial Model Architecture Proposal\n\n**Status:** Proposed. Human approval required before scaffolding.\n\n## Objective\n\n{}\n\n",
        proposal.summary.trim_matches(space)
    );
    for (heading, known, if_empty) in [
        ("Known Facts", true, "No confirmed facts recorded."),
        (
            "Remaining Unknowns",
            false,
            "No architecture-critical unknowns remain.",
        ),
    ] {
        writeln!(out, "## {heading}\n").expect("write to String");
        bullets(
            &mut out,
            facts
                .iter()
                .filter(|fact| fact.known() == known)
                .map(|fact| format!("{}: {}", fact.question, fact.answer)),
            if_empty,
        );
    }
    render_proposal_sections(&mut out, proposal);
    out.push_str("## Decision\n\n- [ ] Approved to scaffold\n- [ ] Revise proposal\n- [ ] Stop after business profile\n");
    out
}

fn ensure_replaceable(
    memory: &cap_std::fs::Dir,
    outputs: &OnboardingOutputs,
    has_profile: bool,
    overwrite: bool,
) -> Result<(), String> {
    if has_profile && !overwrite && !can_replace_seed(memory)? {
        return Err(already_exists(&outputs.profile_path));
    }
    Ok(())
}

fn check_onboarding_targets(
    memory: &cap_std::fs::Dir,
    outputs: &OnboardingOutputs,
    overwrite: bool,
) -> Result<(cap_std::fs::Dir, bool, bool), String> {
    let has_proposal = storage::has_file(memory, &["decisions"], PROPOSAL).map_err(print_error)?;
    let has_profile = storage::has_file(memory, &[], PROFILE).map_err(print_error)?;
    if !overwrite && has_proposal {
        return Err(already_exists(&outputs.proposal_path));
    }
    ensure_replaceable(memory, outputs, has_profile, overwrite)?;
    let decisions = storage::folder(memory, &["decisions"], true).map_err(print_error)?;
    if has_profile {
        storage::require_writable(memory, PROFILE).map_err(print_error)?;
    }
    if has_proposal {
        storage::require_writable(&decisions, PROPOSAL).map_err(print_error)?;
    }
    Ok((decisions, has_profile, has_proposal))
}

impl CompanyWorkspace {
    /// Write the profile and architecture proposal after the required intake is ready.
    ///
    /// # Errors
    ///
    /// Returns an error for incomplete intake or if an output cannot be published safely.
    pub fn render_onboarding(
        &self,
        proposal: &ArchitectureProposal,
        overwrite: bool,
    ) -> Result<OnboardingOutputs, String> {
        let storage = self.storage();
        let _lock = storage.lock().map_err(print_error)?;
        let intake = self.intake()?;
        if intake.round_summary().is_some() {
            return Err("intake is not ready for architecture proposal".into());
        }
        let memory = &storage.memory;
        let path = self.root_path().join(MEMORY);
        let outputs = OnboardingOutputs {
            profile_path: path.join(PROFILE),
            proposal_path: path.join("decisions").join(PROPOSAL),
        };
        let (decisions, has_profile, has_proposal) =
            check_onboarding_targets(memory, &outputs, overwrite)?;
        let profile = render_profile(&intake.business_name, &intake.facts);
        let proposal = render_proposal(&intake.facts, proposal);
        let profile =
            storage::stage_text(memory.try_clone().map_err(print_error)?, PROFILE, &profile)
                .map_err(print_error)?;
        let proposal = storage::stage_text(decisions, PROPOSAL, &proposal).map_err(print_error)?;
        let previous = prepare_staged_file(&profile, has_profile, Some(memory))?;
        prepare_staged_file(&proposal, has_proposal, None)?;
        ensure_replaceable(memory, &outputs, has_profile, overwrite)?;
        profile
            .publish_pair(
                previous,
                &proposal,
                has_proposal,
                &path,
                &path.join("decisions"),
            )
            .map_err(print_error)?;
        Ok(outputs)
    }
}

fn prepare_staged_file(
    staged: &crate::mcp_workspace::Staged,
    exists: bool,
    backup_dir: Option<&cap_std::fs::Dir>,
) -> Result<Option<crate::mcp_workspace::Staged>, String> {
    if !exists {
        return Ok(None);
    }
    staged.check_inputs(&[]).map_err(print_error)?;
    #[cfg(unix)]
    staged.keep_ordinary_permissions().map_err(print_error)?;
    backup_dir
        .map(|dir| storage::stage_previous(dir, PROFILE).map_err(print_error))
        .transpose()
}

pub(crate) fn can_replace_seed(memory: &cap_std::fs::Dir) -> Result<bool, String> {
    match storage::read(memory, &[], PROFILE) {
        Ok(text) => Ok(text.is_some_and(|text| seeded_profile(&text))),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => Ok(false),
        Err(error) => Err(print_error(error)),
    }
}

fn already_exists(path: &std::path::Path) -> String {
    format!("onboarding output already exists: {}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_proposal_publication_failure_restores_the_previous_profile() {
        let scratch = tempfile::tempdir().unwrap();
        CompanyWorkspace::initialize(scratch.path(), "Warehouse").unwrap();
        let workspace = CompanyWorkspace::open(scratch.path()).unwrap().unwrap();
        let memory = &workspace.storage().memory;
        let decisions = storage::folder(memory, &["decisions"], false).unwrap();
        let profile_path = scratch.path().join(MEMORY).join(PROFILE);
        let proposal_path = scratch.path().join(MEMORY).join("decisions").join(PROPOSAL);
        let existing = Some(b"Existing evidence\r\n".as_slice());
        for (original, replace_next) in [(existing, false), (None, false), (existing, true)] {
            let previous = original.map(|bytes| {
                fs::write(&profile_path, bytes).unwrap();
                storage::stage_previous(memory, PROFILE).unwrap()
            });
            let profile =
                storage::stage_text(memory.try_clone().unwrap(), PROFILE, "New profile\n").unwrap();
            let proposal =
                storage::stage_text(decisions.try_clone().unwrap(), PROPOSAL, "New proposal\n")
                    .unwrap();
            fs::create_dir(&proposal_path).unwrap();
            let path = scratch.path().join(MEMORY);
            assert!(
                profile
                    .publish_pair(
                        previous,
                        &proposal,
                        replace_next,
                        &path,
                        &path.join("decisions")
                    )
                    .is_err()
            );
            assert_eq!(fs::read(&profile_path).ok().as_deref(), original);
            assert!(proposal_path.is_dir());
            fs::remove_dir(&proposal_path).unwrap();
            if original.is_some() {
                fs::remove_file(&profile_path).unwrap();
            }
        }
    }
}
