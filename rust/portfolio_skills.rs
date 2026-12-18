//! Group generated skills across the selected portfolio without exposing partial matches.

use cap_std::fs::Dir;
use indexmap::IndexMap;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fmt::Write as _,
    io::{self, Read},
    path::{Path, PathBuf},
};

use super::{Client, Portfolio, directory_identity, open_canonical_directory, support_limit};
use crate::{
    python_text::quote, workspace_admin::print_error, workspace_learning::record_names,
    workspace_storage as storage,
};

/// A generated skill whose recorded SKILL.md is identical across its support.
#[derive(Clone, Debug, Serialize)]
pub struct SkillCandidate {
    pub business_type: String,
    pub name: String,
    pub support: Vec<String>,
    /// Where the matching skill was read.
    pub source: PathBuf,
    /// SHA-256 of the agreed SKILL.md bytes.
    pub source_sha256: String,
}

pub(super) const SKILL: &str = "SKILL.md";

pub(super) fn read_skill(directory: &Dir) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    storage::open_regular(directory, SKILL, false)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(super) fn verify_skill_source(
    source: &Path,
    directory: &Dir,
    agreed: &[u8],
) -> Result<(), String> {
    let recorded =
        open_canonical_directory(source).and_then(|current| directory_identity(&current));
    let expected = directory_identity(directory).map_err(print_error)?;
    if !recorded.is_ok_and(|current| current == expected) {
        return Err(format!(
            "skill source directory changed: {}",
            source.display()
        ));
    }
    if !read_skill(directory).is_ok_and(|bytes| bytes == agreed) {
        return Err(format!(
            "skill source file changed: {}",
            source.join(SKILL).display()
        ));
    }
    Ok(())
}

fn group_skills(
    directory: &Dir,
    index: usize,
    groups: &mut IndexMap<String, Vec<usize>>,
) -> Result<(), String> {
    for name in record_names(directory, "")? {
        let metadata = directory.symlink_metadata(&name).map_err(print_error)?;
        storage::check_plain(&metadata, &name).map_err(print_error)?;
        if !metadata.is_dir() {
            continue;
        }
        let skill = storage::folder(directory, &[&name], false).map_err(print_error)?;
        match skill.symlink_metadata(SKILL) {
            Ok(metadata) => {
                storage::check_plain(&metadata, SKILL).map_err(print_error)?;
                if !metadata.is_file() {
                    return Err(format!("{name}/{SKILL} is not a regular file"));
                }
                groups.entry(name).or_default().push(index);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(print_error(error)),
        }
    }
    Ok(())
}

fn recurring_skill(
    kind: &str,
    name: String,
    clients: &[usize],
    generated: &[(&Client, Dir)],
) -> Result<SkillCandidate, String> {
    let mut source_record = None;
    let mut support = Vec::with_capacity(clients.len());
    for &index in clients {
        let (client, directory) = &generated[index];
        let skill = storage::folder(directory, &[&name], false).map_err(print_error)?;
        let bytes = read_skill(&skill).map_err(|error| {
            format!("{}: {name}/{SKILL}: {error}", quote(&client.reference.path))
        })?;
        if let Some((_, _, first)) = &source_record {
            if first != &bytes {
                return Err(format!(
                    "recurring skill name has different content: {name}"
                ));
            }
        } else {
            let source = client.root.join("skills").join("generated").join(&name);
            source_record = Some((source, skill, bytes));
        }
        support.push(client.reference.path.clone());
    }
    let (source, directory, agreed) = source_record.expect("minimum support is positive");
    verify_skill_source(&source, &directory, &agreed)?;
    let mut source_sha256 = String::with_capacity(64);
    for byte in Sha256::digest(agreed) {
        write!(source_sha256, "{byte:02x}").expect("write to String");
    }
    Ok(SkillCandidate {
        business_type: kind.into(),
        name,
        support,
        source,
        source_sha256,
    })
}
impl Portfolio {
    /// Discover recurring generated skills by name and exact SKILL.md bytes.
    ///
    /// # Errors
    ///
    /// Returns an error for unsafe paths, unreadable records or conflicting content.
    pub fn find_recurring_skills(
        &self,
        kind: &str,
        min_support: usize,
    ) -> Result<Vec<SkillCandidate>, String> {
        support_limit(min_support)?;
        let mut generated = Vec::new();
        let mut groups = IndexMap::<String, Vec<usize>>::new();
        for client in self.of_type(kind) {
            let Some(root) = &client.directory else {
                continue;
            };
            let Some(directory) =
                storage::existing_folder(root, &["skills", "generated"]).map_err(print_error)?
            else {
                continue;
            };
            group_skills(&directory, generated.len(), &mut groups)?;
            generated.push((client, directory));
        }
        let mut candidates = Vec::new();
        for (name, clients) in groups {
            if clients.len() < min_support {
                continue;
            }
            candidates.push(recurring_skill(kind, name, &clients, &generated)?);
        }
        Ok(candidates)
    }
}
