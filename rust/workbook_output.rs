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
use zip::ZipArchive;

use crate::workbook::{SHEETS, build};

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
    save_workbook(&mut workbook, &destination, &[]).map_err(|error| error.to_string())
}

/// Export an entity configuration file to an `.xlsx` destination.
///
/// Stamp the workbook with the file's local modification date. Refuse output
/// paths that identify the source, including symlinks and hard links.
/// The paths recorded in the JSON receipt must be valid UTF-8.
pub fn model_export(
    config: impl AsRef<Path>,
    path: impl AsRef<Path>,
) -> Result<ModelExport, String> {
    from_file(config.as_ref(), path.as_ref()).map_err(|error| error.to_string())
}

fn from_file(config: &Path, path: &Path) -> ExportResult<ModelExport> {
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
    existing_output(&destination, &sources)?;
    let (mut workbook, entity) = build(&yaml, Some(inputs_updated))?;
    save_workbook(&mut workbook, &destination, &sources)?;
    Ok(ModelExport {
        workbook_path: destination,
        sheets: SHEETS,
        config: config.to_owned(),
        inputs_updated,
        entity,
    })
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
    utc.naive_utc()
        .checked_add_signed(TimeDelta::seconds(offset.into()))
        .map(|local| local.date())
        .ok_or_else(|| "local input file modification date is out of range".into())
}

fn destination(path: &Path) -> io::Result<PathBuf> {
    let mut path = std::path::absolute(path)?;
    for _ in 0..SYMLINK_LIMIT {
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
        match fs::symlink_metadata(&candidate) {
            // A dangling final link can name a new destination.
            Ok(metadata) if metadata.is_symlink() => path = parent.join(fs::read_link(candidate)?),
            Ok(_) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(candidate),
            Err(error) => return Err(error),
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

fn resolve_components(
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
            Component::Normal(name) => {
                let candidate = resolved.join(name);
                match fs::canonicalize(&candidate) {
                    Ok(found) => resolved = found,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        match fs::symlink_metadata(&candidate) {
                            Ok(meta) if meta.is_symlink() => {
                                *links = links.checked_sub(1).ok_or_else(|| {
                                    io::Error::new(
                                        io::ErrorKind::InvalidInput,
                                        "too many output symlinks",
                                    )
                                })?;
                                let target = fs::read_link(&candidate)?;
                                resolved = resolve_components(resolved, &target, links)?;
                            }
                            Ok(_) => resolved = candidate,
                            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                                resolved = candidate;
                            }
                            Err(error) => return Err(error),
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(resolved)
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
        return Err("model export requires a regular destination file".into());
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

pub(crate) fn check_archive(file: &mut File, sheet_count: usize) -> ExportResult<()> {
    file.rewind()?;
    let mut archive = ZipArchive::new(BufReader::new(file))?;
    for part in [
        "[Content_Types].xml",
        "_rels/.rels",
        "xl/workbook.xml",
        "xl/_rels/workbook.xml.rels",
        "xl/styles.xml",
    ] {
        archive.by_name(part)?;
    }
    for sheet in 1..=sheet_count {
        archive.by_name(&format!("xl/worksheets/sheet{sheet}.xml"))?;
    }
    for index in 0..archive.len() {
        io::copy(&mut archive.by_index(index)?, &mut io::sink())?;
    }
    Ok(())
}

pub(crate) fn save_workbook(
    workbook: &mut Workbook,
    destination: &Path,
    inputs: &[(&Handle, &str)],
) -> ExportResult<()> {
    let sheets = workbook.worksheets().len();
    replace(destination, inputs, sheets, |file| {
        Ok(workbook.save_to_writer(file)?)
    })
}

fn replace(
    destination: &Path,
    inputs: &[(&Handle, &str)],
    sheets: usize,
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
    if let Some(metadata) = existing_output(destination, inputs)? {
        file.set_permissions(metadata.permissions())?;
    }
    #[cfg(not(unix))]
    existing_output(destination, inputs)?;
    drop(file);
    fs::rename(staged, destination)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn incomplete_workbook_leaves_existing_destination_and_link_intact() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("forecast.xlsx");
        let hardlink = directory.path().join("prior.xlsx");
        fs::write(&target, b"prior workbook").unwrap();
        fs::hard_link(&target, &hardlink).unwrap();
        let prior = fs::metadata(&target).unwrap().permissions();
        for fail_writer in [false, true] {
            let result = replace(&target, &[], 3, |file| {
                file.write_all(b"partial output")?;
                if fail_writer {
                    return Err(io::Error::other("final write failed").into());
                }
                Ok(())
            });
            assert!(result.is_err());
            assert_eq!(fs::read(&target).unwrap(), b"prior workbook");
            assert_eq!(fs::metadata(&target).unwrap().permissions(), prior);
            assert!(same_file::is_same_file(&target, &hardlink).unwrap());
            assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
        }
    }

    #[test]
    fn missing_worksheet_keeps_previous_workbook() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("forecast.xlsx");
        fs::write(&target, b"prior workbook").unwrap();
        let mut workbook = Workbook::new();
        workbook.add_worksheet();

        let result = replace(&target, &[], 2, |file| Ok(workbook.save_to_writer(file)?));
        assert!(result.is_err());
        assert_eq!(fs::read(&target).unwrap(), b"prior workbook");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn replaces_unreadable_regular_workbook_and_preserves_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("forecast.xlsx");
        let config = directory.path().join("config.yaml");
        fs::write(&target, b"prior workbook").unwrap();
        fs::write(&config, b"opening_cash: 500").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o000)).unwrap();
        let input = Handle::from_path(config).unwrap();
        let mut workbook = Workbook::new();
        workbook.add_worksheet();

        save_workbook(&mut workbook, &target, &[(&input, "would replace config")]).unwrap();
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0
        );
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(ZipArchive::new(File::open(target).unwrap()).is_ok());
    }

    #[test]
    fn replacement_rechecks_scenario_identity_after_staging() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("forecast.xlsx");
        let config = directory.path().join("config.yaml");
        let scenarios = directory.path().join("scenarios.yaml");
        fs::write(&config, b"opening_cash: 500").unwrap();
        fs::write(&scenarios, b"scenarios: []").unwrap();
        let config_handle = Handle::from_path(&config).unwrap();
        let scenarios_handle = Handle::from_path(&scenarios).unwrap();
        let inputs = [
            (&config_handle, "would replace config"),
            (&scenarios_handle, "would replace scenarios"),
        ];
        let mut workbook = Workbook::new();
        workbook.add_worksheet();

        let result = replace(&target, &inputs, 1, |file| {
            workbook.save_to_writer(file)?;
            fs::hard_link(&scenarios, &target)?;
            Ok(())
        });
        assert_eq!(result.unwrap_err().to_string(), "would replace scenarios");
        assert!(same_file::is_same_file(&target, &scenarios).unwrap());
        assert_eq!(fs::read(&scenarios).unwrap(), b"scenarios: []");
        assert_eq!(fs::read(&config).unwrap(), b"opening_cash: 500");
    }

    #[test]
    fn direct_yaml_export_shows_when_input_date_is_missing() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("forecast.xlsx");
        model_to_excel(include_str!("model.yaml"), &target, None).unwrap();
        let mut archive = ZipArchive::new(File::open(target).unwrap()).unwrap();
        let mut strings = String::new();
        archive
            .by_name("xl/sharedStrings.xml")
            .unwrap()
            .read_to_string(&mut strings)
            .unwrap();
        assert!(strings.contains(">not given<"));
    }

    #[test]
    fn file_export_refuses_a_hard_link_to_the_input() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config.yaml");
        let destination = directory.path().join("forecast.xlsx");
        let yaml = include_str!("model.yaml");
        fs::write(&config, yaml).unwrap();
        fs::hard_link(&config, &destination).unwrap();

        let error = model_export(&config, &destination).unwrap_err();
        assert!(error.contains("must not overwrite the source"));
        assert!(same_file::is_same_file(&config, &destination).unwrap());
        assert_eq!(fs::read_to_string(config).unwrap(), yaml);
    }

    #[test]
    fn workbook_formula_limits_are_checked_before_replacement() {
        use serde_json::{Value, json};

        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("forecast.xlsx");
        fs::write(&destination, b"previous forecast").unwrap();
        let mut cfg: Value = yaml_serde::from_str(include_str!("model.yaml")).unwrap();
        cfg["horizon_months"] = json!(1);
        let debt: Vec<_> = (0..256).map(|n| json!({
            "name": format!("Facility {n}"), "kind": "loc", "opening_balance": 0, "annual_rate": 0
        })).collect();
        cfg["debt"] = json!(debt);
        assert!(
            model_to_excel(&cfg.to_string(), &destination, None)
                .unwrap_err()
                .contains("255 instruments")
        );
        assert_eq!(fs::read(&destination).unwrap(), b"previous forecast");
        cfg["debt"].as_array_mut().unwrap().pop();
        model_to_excel(&cfg.to_string(), &destination, None).unwrap();
        let after = fs::read(&destination).unwrap();

        let channel = cfg["channels"][0].clone();
        cfg["channels"] = json!(
            (0..500)
                .map(|n| {
                    let mut channel = channel.clone();
                    channel["name"] = json!(format!("Channel {n}"));
                    channel["annual_revenue"] = json!(0);
                    channel
                })
                .collect::<Vec<_>>()
        );
        assert!(
            model_to_excel(&cfg.to_string(), &destination, None)
                .unwrap_err()
                .contains("cogs formula")
        );
        assert_eq!(fs::read(&destination).unwrap(), after);
    }

    #[cfg(unix)]
    #[test]
    fn file_export_rejects_paths_that_cannot_be_written_to_the_receipt() {
        use std::{
            ffi::OsStr,
            os::unix::{ffi::OsStrExt, fs::symlink},
        };

        let directory = tempfile::tempdir().unwrap();
        let invalid_config = directory
            .path()
            .join(OsStr::from_bytes(b"config-\xff.yaml"));
        let invalid_target = directory
            .path()
            .join(OsStr::from_bytes(b"forecast-\xff.xlsx"));
        let config = directory.path().join("config.yaml");
        let target = directory.path().join("forecast.xlsx");
        let link = directory.path().join("linked.xlsx");
        let yaml = include_str!("model.yaml");
        fs::write(&invalid_config, yaml).unwrap();
        fs::write(&config, yaml).unwrap();
        fs::write(&target, b"previous forecast").unwrap();
        fs::write(&invalid_target, b"previous linked forecast").unwrap();
        symlink(&invalid_target, &link).unwrap();

        for (source, output) in [(&invalid_config, &target), (&config, &link)] {
            assert!(
                model_export(source, output)
                    .unwrap_err()
                    .contains("UTF-8 paths")
            );
        }
        assert_eq!(fs::read(&target).unwrap(), b"previous forecast");
        assert_eq!(
            fs::read(&invalid_target).unwrap(),
            b"previous linked forecast"
        );
        assert!(link.is_symlink());
    }
}
