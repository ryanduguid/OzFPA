//! Rebuildable Python-compatible indexes of workspace memory.

use std::{fmt::Write as _, fs, io, path::Path};

use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};

use crate::{
    cash13_exports::yaml_label,
    workspace_admin::print_error,
    workspace_context::{entry_tokens, title},
    workspace_learning::universal_newlines,
    workspace_storage as storage,
    workspace_yaml::saved_record,
};

/// A single document with its path relative to the memory directory.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub path: String,
    pub category: String,
    pub title: String,
    pub text: String,
    #[serde(default)]
    pub tokens: Vec<String>,
}

/// A snapshot for repeated searches. Rebuild it after editing the source documents.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryIndex {
    #[serde(default = "version")]
    pub schema_version: i64,
    #[serde(default)]
    pub entries: Vec<MemoryEntry>,
}

fn version() -> i64 {
    1
}

impl Default for MemoryIndex {
    fn default() -> Self {
        Self {
            schema_version: version(),
            entries: Vec::new(),
        }
    }
}

/// Index Markdown and YAML under the specified memory directory (typically `.fpa`).
/// A missing directory yields an empty index. Links and invalid UTF-8 are skipped.
///
/// # Errors
///
/// Returns an error if the directory cannot be traversed or a file cannot be read.
pub fn build_memory_index(workspace: &Path) -> Result<MemoryIndex, String> {
    let memory = match storage::open_root(workspace) {
        Ok(memory) => memory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(MemoryIndex::default()),
        Err(error) => return Err(print_error(error)),
    };
    let mut index = MemoryIndex::default();
    visit(&memory, |path, category, stem, text| {
        index.entries.push(MemoryEntry {
            title: title(stem, &text),
            tokens: entry_tokens(&path, &text),
            category: category.into(),
            path,
            text,
        });
    })?;
    // Python sorts Path objects here. Search ties use the original path strings.
    #[cfg(windows)]
    index
        .entries
        .sort_by_cached_key(|entry| std::path::PathBuf::from(entry.path.to_lowercase()));
    #[cfg(not(windows))]
    index
        .entries
        .sort_by(|a, b| a.path.split('/').cmp(b.path.split('/')));
    Ok(index)
}

/// Read a YAML index saved by Python or Rust without consulting the source files.
///
/// # Errors
///
/// Returns an error if the index is missing, unreadable or malformed.
pub fn load_memory_index(path: &Path) -> Result<MemoryIndex, String> {
    let contents = fs::read_to_string(path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            format!("memory index not found: {}", path.display())
        } else {
            print_error(error)
        }
    })?;
    saved_record(&contents)
}

/// Atomically replace the derived YAML file at `path`. It contains the full text
/// of each document, so use a private destination such as `.fpa/index.yaml`.
///
/// # Errors
///
/// Returns an error for an invalid file name or a failed write.
pub fn save_memory_index(index: &MemoryIndex, path: &Path) -> Result<(), String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("expected a UTF-8 index filename")?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    #[cfg(windows)]
    crate::workspace_windows::check_name(name.as_ref()).map_err(print_error)?;
    let directory = storage::create_root(parent).map_err(print_error)?;
    storage::write(&directory, parent, &[], name, &index.yaml(), true).map_err(print_error)
}

impl MemoryIndex {
    fn yaml(&self) -> String {
        // Quote every string, including date-like titles and tokens such as `on`
        // and `01`, so Python's YAML reader keeps their original types.
        let mut out = format!("schema_version: {}\nentries:", self.schema_version);
        if self.entries.is_empty() {
            out.push_str(" []");
        }
        for entry in &self.entries {
            write!(
                out,
                "\n- path: {}\n  category: {}\n  title: {}\n  text: {}\n  tokens:",
                yaml_label(&entry.path),
                yaml_label(&entry.category),
                yaml_label(&entry.title),
                yaml_label(&entry.text)
            )
            .expect("write to String");
            if entry.tokens.is_empty() {
                out.push_str(" []");
            }
            for token in &entry.tokens {
                write!(out, "\n  - {}", yaml_label(token)).expect("write to String");
            }
        }
        out.push('\n');
        out
    }
}

fn is_document(name: &str) -> bool {
    !matches!(name, "index.yaml" | "context-pack.md")
        && Path::new(name).extension().is_some_and(|extension| {
            ["md", "yaml", "yml"]
                .iter()
                .any(|kind| extension.eq_ignore_ascii_case(kind))
        })
}

pub(super) fn visit(
    memory: &Dir,
    mut document: impl FnMut(String, &str, &str, String),
) -> Result<usize, String> {
    let mut pending = vec![Vec::<String>::new()];
    let mut entry_count = 0;
    while let Some(path) = pending.pop() {
        let parts = path.iter().map(String::as_str).collect::<Vec<_>>();
        let directory = storage::folder(memory, &parts, false).map_err(print_error)?;
        for entry in directory.entries().map_err(print_error)? {
            let entry = entry.map_err(print_error)?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            #[cfg(windows)]
            if crate::workspace_windows::check_name(name.as_ref()).is_err() {
                continue;
            }
            let metadata = directory.symlink_metadata(&name).map_err(print_error)?;
            if storage::check_plain(&metadata, &name).is_err() {
                continue;
            }
            if metadata.is_dir() {
                let mut child = path.clone();
                child.push(name);
                pending.push(child);
                continue;
            }
            if !metadata.is_file() || !is_document(&name) {
                continue;
            }
            let Some(text) = read_document(&directory, &name)? else {
                continue;
            };
            entry_count += 1;
            let stem = Path::new(&name)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or(&name);
            let category = path.first().map_or(stem, String::as_str);
            let relative = parts
                .iter()
                .copied()
                .chain([name.as_str()])
                .collect::<Vec<_>>()
                .join("/");
            document(relative, category, stem, text);
        }
    }
    Ok(entry_count)
}

fn read_document(directory: &Dir, name: &str) -> Result<Option<String>, String> {
    match storage::read(directory, &[], name) {
        Ok(Some(text)) if text.contains('\r') => Ok(Some(universal_newlines(&text))),
        Ok(text) => Ok(text),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => Ok(None),
        Err(error) => Err(print_error(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disappearing_document_is_skipped_but_a_replaced_file_reports_an_error() {
        let temp = tempfile::tempdir().unwrap();
        let directory = storage::open_root(temp.path()).unwrap();
        assert_eq!(read_document(&directory, "terms.md").unwrap(), None);
        directory.create_dir("terms.md").unwrap();
        assert!(read_document(&directory, "terms.md").is_err());
    }
}
