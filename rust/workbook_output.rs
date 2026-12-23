//! Verify staged workbooks and protect their source files before replacement.

use std::{
    error::Error,
    fs::{self, File},
    io::{self, BufReader, Read, Seek},
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

use chrono::{DateTime, Local, NaiveDate, TimeDelta, Utc};
use rust_xlsxwriter::Workbook;
use same_file::Handle;
use serde::Serialize;
use zip::{ZipArchive, result::ZipError};

use crate::{
    workbook::{SHEETS, build},
    xero_csv::file_error,
};

pub(crate) type ExportResult<T> = Result<T, Box<dyn Error>>;
const SYMLINK_LIMIT: usize = 40;

/// The workbook's resolved location, tabs and input provenance.
#[derive(Debug, Serialize)]
pub struct ModelExport {
    pub workbook_path: PathBuf,
    pub sheets: [&'static str; 3],
    pub config: PathBuf,
    pub inputs_updated: NaiveDate,
    pub entity: String,
}

/// Compile a monthly entity YAML document into an editable Excel workbook.
///
/// Run the cash forecast and verify the staged workbook package before replacing
/// the destination. The optional date records when the assumptions last changed.
/// Use [model_export] when the source is a file to protect its identity.
pub fn model_to_excel(
    config: &str,
    path: impl AsRef<Path>,
    inputs_updated: Option<NaiveDate>,
) -> Result<(), String> {
    let (mut workbook, _) = build(config, inputs_updated)?;
    let destination = destination(path.as_ref()).map_err(|error| error.to_string())?;
    save_workbook(&mut workbook, &destination, &[], true).map_err(|error| error.to_string())
}

/// Export an entity configuration file to an `.xlsx` destination.
///
/// Stamp the workbook with the file's local modification date. Refuse output
/// paths that identify the source, including symlinks and hard links.
/// Refuse any other existing file unless `overwrite` is true.
/// The paths recorded in the JSON receipt must be valid UTF-8.
pub fn model_export(
    config: impl AsRef<Path>,
    path: impl AsRef<Path>,
    overwrite: bool,
) -> Result<ModelExport, String> {
    from_file(config.as_ref(), path.as_ref(), overwrite).map_err(|error| error.to_string())
}

fn from_file(config: &Path, path: &Path, overwrite: bool) -> ExportResult<ModelExport> {
    let mut file = File::open(config).map_err(|error| format!("{}: {error}", config.display()))?;
    let mut yaml = String::new();
    file.read_to_string(&mut yaml)?;
    let destination = destination(path)?;
    if config.to_str().is_none() || destination.to_str().is_none() {
        return Err("model export needs UTF-8 paths for its receipt".into());
    }
    if !destination
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xlsx"))
    {
        return Err("model export requires an .xlsx output path".into());
    }
    let inputs_updated = local_date(file.metadata()?.modified()?)?;
    let input = Handle::from_file(file)?;
    let sources = [(
        &input,
        "model export must not overwrite the source configuration",
    )];
    check_output(&destination, &sources, overwrite)?;
    let (mut workbook, entity) = build(&yaml, Some(inputs_updated))?;
    save_workbook(&mut workbook, &destination, &sources, overwrite)?;
    Ok(ModelExport {
        workbook_path: destination,
        sheets: SHEETS,
        config: config.to_owned(),
        inputs_updated,
        entity,
    })
}

pub(crate) fn date_with_offset(utc: DateTime<Utc>, offset_seconds: i64) -> ExportResult<NaiveDate> {
    utc.naive_utc()
        .checked_add_signed(TimeDelta::seconds(offset_seconds))
        .map(|local| local.date())
        .ok_or_else(|| "local input file modification date is out of range".into())
}

fn local_date(time: SystemTime) -> ExportResult<NaiveDate> {
    let signed = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(after) => TimeDelta::from_std(after)?,
        Err(before) => -TimeDelta::from_std(before.duration())?,
    };
    let utc = DateTime::<Utc>::UNIX_EPOCH
        .checked_add_signed(signed)
        .ok_or("input file modification date is out of range")?;
    let offset = utc.with_timezone(&Local).offset().local_minus_utc();
    date_with_offset(utc, offset.into())
}

fn destination(path: &Path) -> io::Result<PathBuf> {
    destination_with_limit(path, SYMLINK_LIMIT)
}

pub(crate) fn destination_with_limit(path: &Path, limit: usize) -> io::Result<PathBuf> {
    let mut path = std::path::absolute(path)?;
    for _ in 0..limit {
        match fs::canonicalize(&path) {
            Ok(resolved) => return Ok(resolved),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let name = path.file_name().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "expected an output file")
        })?;
        let parent = fs::canonicalize(path.parent().expect("absolute file has a parent"))?;
        let candidate = parent.join(name);
        if fs::symlink_metadata(&candidate).is_ok_and(|metadata| metadata.is_symlink()) {
            // A dangling final link can name a new destination.
            path = parent.join(fs::read_link(candidate)?);
        } else {
            return Ok(candidate);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "too many output symlinks",
    ))
}

pub(crate) fn destination_with_missing_parents(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    match fs::canonicalize(&path) {
        Ok(resolved) => Ok(resolved),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut links = SYMLINK_LIMIT;
            resolve_components(PathBuf::new(), &path, &mut links)
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn resolve_components(
    mut resolved: PathBuf,
    path: &Path,
    links: &mut usize,
) -> io::Result<PathBuf> {
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::RootDir | Component::Prefix(_) => resolved.push(part.as_os_str()),
            Component::Normal(name) => resolved = resolve_child(resolved, name, links)?,
        }
    }
    Ok(resolved)
}

fn resolve_child(
    parent: PathBuf,
    name: &std::ffi::OsStr,
    links: &mut usize,
) -> io::Result<PathBuf> {
    let candidate = parent.join(name);
    match fs::canonicalize(&candidate) {
        Ok(found) => return Ok(found),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    // An unresolved component may be a dangling link to a new directory.
    if fs::symlink_metadata(&candidate).is_ok_and(|meta| meta.is_symlink()) {
        *links = links.checked_sub(1).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "too many output symlinks")
        })?;
        let target = fs::read_link(candidate)?;
        resolve_components(parent, &target, links)
    } else {
        Ok(candidate)
    }
}

pub(crate) fn existing_output(
    path: &Path,
    inputs: &[(&Handle, &str)],
) -> ExportResult<Option<fs::Metadata>> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() {
        let name = path.file_name().unwrap_or_default().display();
        return Err(format!("{name} is not a regular file; choose another output path").into());
    }
    if !inputs.is_empty() {
        #[cfg(unix)]
        let matches = {
            use std::os::unix::fs::MetadataExt;
            |input: &Handle| (metadata.dev(), metadata.ino()) == (input.dev(), input.ino())
        };
        #[cfg(not(unix))]
        let destination = Handle::from_path(path)?;
        #[cfg(not(unix))]
        let matches = |input: &Handle| destination == *input;
        if let Some((_, message)) = inputs.iter().find(|(input, _)| matches(input)) {
            return Err((*message).into());
        }
    }
    Ok(Some(metadata))
}

/// Refuse an existing output unless the caller asked to replace it.
pub(crate) fn check_output(
    path: &Path,
    inputs: &[(&Handle, &str)],
    overwrite: bool,
) -> ExportResult<Option<fs::Metadata>> {
    let existing = existing_output(path, inputs)?;
    if existing.is_some() && !overwrite {
        return Err(already_exists(path, "--overwrite").into());
    }
    Ok(existing)
}

/// Say why a new file could not be published on a file system without hard links.
pub(crate) fn explain_no_hard_links(error: io::Error) -> io::Error {
    // Unix reports EPERM (1). Windows reports ERROR_INVALID_FUNCTION (1) or
    // ERROR_NOT_SUPPORTED (50).
    let unsupported = error.kind() == io::ErrorKind::Unsupported
        || error.raw_os_error() == Some(1)
        || (cfg!(windows) && error.raw_os_error() == Some(50));
    if !unsupported {
        return error;
    }
    io::Error::new(
        io::ErrorKind::Unsupported,
        "this file system does not support hard links, so a new file cannot be saved without the risk of \
         replacing another; save to a different drive, or allow the output to be overwritten",
    )
}

/// The Windows access right that a replacement needs on the previous file.
#[cfg(windows)]
pub(crate) const DELETE: u32 = 0x0001_0000;

/// Say what to do when Windows refuses to replace a file that a program has open.
///
/// Windows also reports 'Access is denied' for a read-only file or a missing permission. `opened` is the result of
/// opening the previous file with only [DELETE] access and all sharing, which tells them apart and changes nothing.
/// A rename onto itself could change the case of the name.
#[cfg(windows)]
pub(crate) fn explain_open_file<T>(error: io::Error, opened: io::Result<T>) -> io::Error {
    const SHARING_VIOLATION: i32 = 32;
    if opened.err().and_then(|error| error.raw_os_error()) != Some(SHARING_VIOLATION) {
        return error;
    }
    io::Error::new(
        error.kind(),
        format!("{error} If the file is open in Excel or another program, close it and try again."),
    )
}

/// Name the output that could not be published, and the option that replaces it.
pub(crate) fn publish_error(path: &Path, option: &str, error: io::Error) -> String {
    match error.kind() {
        io::ErrorKind::AlreadyExists => already_exists(path, option),
        _ => file_error(path, error),
    }
}

pub(crate) fn already_exists(path: &Path, option: &str) -> String {
    let name = path.file_name().unwrap_or_default().display();
    format!("{name} already exists; pass {option} to replace it")
}

pub(crate) fn check_archive(file: &mut File, sheet_count: usize) -> ExportResult<()> {
    file.rewind()?;
    let mut archive = ZipArchive::new(BufReader::new(file))?;
    let required = [
        "[Content_Types].xml",
        "_rels/.rels",
        "xl/workbook.xml",
        "xl/_rels/workbook.xml.rels",
        "xl/styles.xml",
    ];
    let mut essential = vec![false; archive.len()];
    let mut require = |name: &str| -> Result<(), ZipError> {
        let index = archive.index_for_name(name).ok_or(ZipError::FileNotFound)?;
        essential[index] = true;
        Ok(())
    };
    for part in required {
        require(part)?;
    }
    for sheet in 1..=sheet_count {
        require(&format!("xl/worksheets/sheet{sheet}.xml"))?;
    }
    // Read every part through to its checksum before replacing the previous file.
    for (index, required) in essential.into_iter().enumerate() {
        let mut part = archive.by_index(index)?;
        if io::copy(&mut part, &mut io::sink())? == 0 && required {
            return Err(format!("empty workbook part: {}", part.name()?).into());
        }
    }
    Ok(())
}

pub(crate) fn save_workbook(
    workbook: &mut Workbook,
    destination: &Path,
    inputs: &[(&Handle, &str)],
    overwrite: bool,
) -> ExportResult<()> {
    let sheets = workbook.worksheets().len();
    publish(destination, inputs, sheets, overwrite, |file| {
        Ok(workbook.save_to_writer(file)?)
    })
}

fn publish(
    destination: &Path,
    inputs: &[(&Handle, &str)],
    sheets: usize,
    overwrite: bool,
    write: impl FnOnce(&mut File) -> ExportResult<()>,
) -> ExportResult<()> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".fpa-export-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let parent = destination
        .parent()
        .ok_or("model export needs a destination directory")?;
    let folder = builder.tempdir_in(parent)?;
    let staged = folder.path().join("workbook.xlsx");
    let mut file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&staged)?;
    write(&mut file)?;
    check_archive(&mut file, sheets)?;
    #[cfg(unix)]
    if let Some(metadata) = check_output(destination, inputs, overwrite)? {
        file.set_permissions(metadata.permissions())?;
    }
    #[cfg(not(unix))]
    check_output(destination, inputs, overwrite)?;
    drop(file);
    if overwrite {
        let renamed = fs::rename(staged, destination);
        #[cfg(windows)]
        let renamed = renamed.map_err(|error| {
            use std::os::windows::fs::OpenOptionsExt;

            let opened = File::options().access_mode(DELETE).open(destination);
            let name = destination.file_name().unwrap_or_default();
            file_error(name.as_ref(), explain_open_file(error, opened))
        });
        renamed?;
    } else {
        // A file another process adds after the check is kept.
        tempfile::TempPath::try_from_path(staged)?
            .persist_noclobber(destination)
            .map_err(|error| {
                let error = explain_no_hard_links(error.error);
                publish_error(destination, "--overwrite", error)
            })?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "workbook_output_tests.rs"]
mod tests;
