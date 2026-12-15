//! Stage complete connector bundles and retain the previous bundle on failure.

use std::{
    io::{self, Write as _},
    path::Path,
};

use cap_std::fs::{Dir, OpenOptions};

use crate::{
    mcp_workspace::staging_directory, workspace_admin::print_error, workspace_storage as storage,
};

fn check_tree(root: Dir) -> Result<(), String> {
    let mut pending = vec![root];
    while let Some(directory) = pending.pop() {
        for entry in directory.entries().map_err(print_error)? {
            let child = entry
                .map_err(print_error)?
                .file_name()
                .into_string()
                .map_err(|_| "connector tree paths must be UTF-8")?;
            let meta = directory.symlink_metadata(&child).map_err(print_error)?;
            storage::check_plain(&meta, &child).map_err(print_error)?;
            if meta.is_dir() {
                pending.push(storage::folder(&directory, &[&child], false).map_err(print_error)?);
            }
        }
    }

    Ok(())
}

pub(crate) fn inspect_bundle(
    parent: &Dir,
    name: &str,
    path: &Path,
    overwrite: bool,
) -> Result<bool, String> {
    match parent.symlink_metadata(name) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(print_error(error)),
        Ok(meta) => {
            storage::check_plain(&meta, name).map_err(print_error)?;
            if !meta.is_dir() {
                return Err(format!(
                    "connector bundle is not a directory: {}",
                    path.display()
                ));
            }
        }
    }
    if !overwrite {
        return Err(format!(
            "connector bundle already exists: {}",
            path.display()
        ));
    }
    check_tree(storage::folder(parent, &[name], false).map_err(print_error)?)?;
    Ok(true)
}

pub(crate) fn rollback_bundle(
    stage: &Dir,
    parent: &Dir,
    name: &str,
    stage_path: &Path,
    existing: bool,
    error: io::Error,
) -> (bool, String) {
    if existing && let Err(rollback) = stage.rename("previous", parent, name) {
        return (
            true,
            format!(
                "connector install failed: {error}. Previous bundle retained at {}: {rollback}",
                stage_path.join("previous").display()
            ),
        );
    }
    (false, print_error(error))
}

pub(crate) fn finish_install(
    stage: Dir,
    stage_path: &Path,
    result: Result<(), (bool, String)>,
) -> Result<Option<String>, String> {
    if let Err((true, error)) = result {
        return Err(error);
    }
    let cleanup = stage.remove_open_dir_all().err().map(|error| {
        format!(
            "could not remove connector staging directory {}: {error}",
            stage_path.display()
        )
    });
    match (result, cleanup) {
        (Ok(()), warning) => Ok(warning),
        (Err((_, error)), Some(cleanup)) => Err(format!("{error}. {cleanup}")),
        (Err((_, error)), None) => Err(error),
    }
}

pub(crate) fn install_bundle(
    parent: &Dir,
    name: &str,
    path: &Path,
    overwrite: bool,
    build: impl FnOnce(&Dir) -> io::Result<()>,
) -> Result<Option<String>, String> {
    inspect_bundle(parent, name, path, overwrite)?;
    let (temporary, stage) = staging_directory(parent).map_err(print_error)?;
    let stage_path = path.with_file_name(temporary);
    let result = (|| -> Result<(), (bool, String)> {
        let fail = |error| (false, print_error(error));
        let bundle = storage::folder(&stage, &["bundle"], true).map_err(fail)?;
        build(&bundle).map_err(fail)?;
        drop(bundle);
        let existing = inspect_bundle(parent, name, path, overwrite).map_err(|e| (false, e))?;
        if existing {
            parent.rename(name, &stage, "previous").map_err(fail)?;
        }
        if let Err(error) = stage.rename("bundle", parent, name) {
            return Err(rollback_bundle(
                &stage,
                parent,
                name,
                &stage_path,
                existing,
                error,
            ));
        }
        Ok(())
    })();
    finish_install(stage, &stage_path, result)
}

pub(super) fn write_new(dir: &Dir, name: &str, content: &[u8]) -> io::Result<()> {
    let mut file = dir.open_with(name, OpenOptions::new().write(true).create_new(true))?;
    file.write_all(content)?;
    file.sync_all()
}

pub(super) fn write_text(dir: &Dir, name: &str, text: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        write_new(dir, name, text.replace('\n', "\r\n").as_bytes())
    }
    #[cfg(not(windows))]
    {
        write_new(dir, name, text.as_bytes())
    }
}
