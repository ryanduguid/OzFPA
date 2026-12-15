//! Reproducible SHA-256 evidence for a folder of generated outputs.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    io::{self, Read},
    path::Path,
};

use cap_std::fs::Dir;
use same_file::Handle;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{mcp_workspace::STAGING_PREFIX, workspace_storage as storage};

const NAME: &str = "manifest.json";
const FORMAT: &str = "ozfpa-output-manifest/1";
const TEXT_EXTENSIONS: [&str; 6] = ["csv", "json", "md", "txt", "yaml", "yml"];
const LINE_ENDINGS: &str =
    "CRLF is read as LF in .csv, .json, .md, .txt, .yaml, .yml files; other files are raw bytes";

/// The files, exclusions and hashing rules recorded in `manifest.json`.
#[derive(Debug, Serialize)]
pub struct OutputManifest {
    pub format: &'static str,
    pub line_endings: &'static str,
    pub unhashed: Vec<String>,
    pub files: BTreeMap<String, String>,
}

fn staging_name(name: &str) -> bool {
    name.strip_prefix(STAGING_PREFIX).is_some_and(|suffix| {
        suffix.len() == 32
            && suffix
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn output_metadata(
    directory: &Dir,
    name: &str,
    relative: &str,
    writing: bool,
) -> io::Result<cap_std::fs::Metadata> {
    #[cfg(windows)]
    crate::workspace_windows::check_name(name.as_ref())?;
    let metadata = directory.symlink_metadata(name)?;
    storage::check_plain(&metadata, relative)?;
    if writing && metadata.is_dir() && staging_name(name) {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("an output write is still staged: {relative}"),
        ));
    }
    Ok(metadata)
}

fn output_name(entry: cap_std::fs::DirEntry, prefix: &str) -> io::Result<(String, String)> {
    let name = entry.file_name().into_string().map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidData, "output filenames must be UTF-8")
    })?;
    let relative = if prefix.is_empty() {
        name.clone()
    } else {
        format!("{prefix}/{name}")
    };
    Ok((name, relative))
}

fn visit_files(
    root: &Dir,
    skip: &BTreeSet<&str>,
    writing: bool,
    mut visit: impl FnMut(&Dir, &str, String) -> io::Result<()>,
) -> io::Result<()> {
    let mut stack = vec![(root.try_clone()?, root.entries()?, String::new())];
    while let Some((directory, entries, prefix)) = stack.last_mut() {
        let Some(entry) = entries.next().transpose()? else {
            stack.pop();
            continue;
        };
        let (name, relative) = output_name(entry, prefix)?;
        if relative == NAME {
            continue;
        }
        let metadata = output_metadata(directory, &name, &relative, writing)?;
        if metadata.is_dir() {
            let child = storage::open_directory(directory, Path::new(&name))?;
            let entries = child.entries()?;
            stack.push((child, entries, relative));
        } else if metadata.is_file() && !skip.contains(relative.as_str()) {
            visit(directory, &name, relative)?;
        }
    }
    Ok(())
}

fn hash_file(directory: &Dir, name: &str) -> io::Result<String> {
    let text = Path::new(name).extension().is_some_and(|extension| {
        TEXT_EXTENSIONS
            .iter()
            .any(|suffix| extension.eq_ignore_ascii_case(suffix))
    });
    let mut file = storage::open_regular(directory, name, false)?;
    hash_reader(&mut file, text)
}

pub(crate) fn hash_reader(reader: &mut impl Read, text: bool) -> io::Result<String> {
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    let mut pending_cr = false;
    loop {
        let count = match reader.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            break;
        }
        let chunk = &mut buffer[..count];
        if pending_cr && chunk[0] != b'\n' {
            digest.update(b"\r");
        }
        if !text || !chunk.contains(&b'\r') {
            digest.update(chunk);
            pending_cr = false;
            continue;
        }
        pending_cr = chunk.last() == Some(&b'\r');
        let mut copied = 0;
        for index in 0..count - usize::from(pending_cr) {
            let byte = chunk[index];
            if byte != b'\r' || chunk[index + 1] != b'\n' {
                chunk[copied] = byte;
                copied += 1;
            }
        }
        digest.update(&chunk[..copied]);
    }
    if pending_cr {
        digest.update(b"\r");
    }
    let mut checksum = String::with_capacity(64);
    for byte in digest.finalize() {
        write!(checksum, "{byte:02x}").expect("write to String");
    }
    Ok(checksum)
}

fn hash_named_file(directory: &Dir, name: &str, relative: &str) -> io::Result<String> {
    hash_file(directory, name)
        .map_err(|error| io::Error::new(error.kind(), format!("{relative}: {error}")))
}

fn manifest_text(manifest: &OutputManifest) -> Result<String, serde_json::Error> {
    let json = serde_json::to_string_pretty(manifest)?;
    let mut output = String::with_capacity(json.len() + 1);
    for character in json.chars() {
        if character.is_ascii() && character != '\u{7f}' {
            output.push(character);
        } else {
            for unit in character.encode_utf16(&mut [0; 2]) {
                write!(output, "\\u{unit:04x}").expect("write to String");
            }
        }
    }
    output.push('\n');
    Ok(output)
}

pub(crate) fn require_exact_entry(root: &Dir, target: &str) -> io::Result<()> {
    for entry in root.entries()? {
        if entry?.file_name() == target {
            return Ok(());
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("existing manifest filename must be spelled {target}"),
    ))
}

fn exact_manifest_name(root: &Dir) -> io::Result<bool> {
    match root.symlink_metadata(NAME) {
        Ok(metadata) => storage::check_plain(&metadata, NAME)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    }
    require_exact_entry(root, NAME)?;
    Ok(true)
}

pub(crate) fn stream_matches(reader: &mut impl Read, expected: &[u8]) -> io::Result<bool> {
    let mut buffer = [0; 8192];
    for chunk in expected.chunks(buffer.len()) {
        let current = &mut buffer[..chunk.len()];
        reader.read_exact(current)?;
        if current != chunk {
            return Ok(false);
        }
    }
    Ok(reader.read(&mut buffer[..1])? == 0)
}

fn manifest_matches(root: &Dir, text: &str) -> io::Result<bool> {
    let file = storage::open_regular(root, NAME, false)?;
    #[cfg(windows)]
    let expected = text.replace('\n', "\r\n");
    #[cfg(not(windows))]
    let expected = text;
    if file.metadata()?.len() != expected.len() as u64 {
        return Ok(false);
    }
    if !stream_matches(&mut &file, expected.as_bytes())? {
        return Ok(false);
    }
    let original = Handle::from_file(file)?;
    let current = Handle::from_file(storage::open_regular(root, NAME, false)?)?;
    Ok(original == current)
}

/// Hash the existing output folder and atomically publish a changed manifest.
///
/// Use slash-separated relative names for excluded files. Exclusions can
/// name files that have not been produced yet.
///
/// # Errors
///
/// Returns an error for unsafe paths, unreadable files or failed publication.
pub fn write_output_manifest(path: &Path, unhashed: &[String]) -> Result<OutputManifest, String> {
    let root = storage::open_root(path).map_err(|error| error.to_string())?;
    let skip: BTreeSet<_> = unhashed.iter().map(String::as_str).collect();
    let mut files = BTreeMap::new();
    visit_files(&root, &skip, true, |directory, name, relative| {
        let digest = hash_named_file(directory, name, &relative)?;
        files.insert(relative, digest);
        Ok(())
    })
    .map_err(|error| error.to_string())?;
    let manifest = OutputManifest {
        format: FORMAT,
        line_endings: LINE_ENDINGS,
        unhashed: skip.into_iter().map(str::to_owned).collect(),
        files,
    };
    let text = manifest_text(&manifest).map_err(|error| error.to_string())?;
    if exact_manifest_name(&root).map_err(|error| error.to_string())? {
        if manifest_matches(&root, &text).unwrap_or(false) {
            return Ok(manifest);
        }
        storage::write(&root, path, &[], NAME, &text, true)
    } else {
        storage::write_new(&root, path, &[], NAME, &text)
    }
    .map_err(|error| error.to_string())?;
    Ok(manifest)
}

fn read_exact_manifest(root: &Dir) -> Result<Option<String>, String> {
    if !exact_manifest_name(root).map_err(|error| error.to_string())? {
        return Ok(None);
    }
    storage::read(root, &[], NAME).map_err(|error| format!("{NAME}: {error}"))
}

/// Report missing, changed and extra files in those three groups.
///
/// Missing and malformed manifests appear in the report alongside file issues.
///
/// # Errors
///
/// Returns an error if the output folder or its manifest cannot be read safely.
pub fn verify_output_manifest(path: &Path) -> Result<Vec<String>, String> {
    let missing_manifest = || vec![format!("missing: {NAME}")];
    let root = match storage::open_root(path) {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(missing_manifest()),
        Err(error) => return Err(error.to_string()),
    };
    let Some(text) = read_exact_manifest(&root)? else {
        return Ok(missing_manifest());
    };
    let manifest: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let invalid = || vec![format!("{NAME}: not a {FORMAT} manifest")];
    let (Some(files), Some(unhashed), Some(FORMAT)) = (
        manifest.get("files").and_then(Value::as_object),
        manifest.get("unhashed").and_then(Value::as_array),
        manifest.get("format").and_then(Value::as_str),
    ) else {
        return Ok(invalid());
    };
    let Some(skip): Option<BTreeSet<_>> = unhashed.iter().map(Value::as_str).collect() else {
        return Ok(invalid());
    };
    let mut missing: BTreeSet<_> = files.keys().map(String::as_str).collect();
    let mut changed = BTreeSet::new();
    let mut extra = BTreeSet::new();
    visit_files(&root, &skip, false, |directory, name, relative| {
        if let Some(expected) = files.get(&relative) {
            missing.remove(relative.as_str());
            let actual = hash_named_file(directory, name, &relative)?;
            if expected.as_str() != Some(actual.as_str()) {
                changed.insert(relative);
            }
        } else {
            extra.insert(relative);
        }
        Ok(())
    })
    .map_err(|error| error.to_string())?;
    Ok(missing
        .into_iter()
        .map(|name| format!("missing: {name}"))
        .chain(changed.into_iter().map(|name| format!("changed: {name}")))
        .chain(extra.into_iter().map(|name| format!("extra: {name}")))
        .collect())
}
