//! File access relative to the directory selected when the server starts.

use std::{
    ffi::OsString,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, DirBuilder, Metadata, OpenOptions};
use same_file::Handle;
use serde_json::value::RawValue;

#[cfg(windows)]
use crate::workbook_output::{DELETE, explain_open_file};
use crate::{
    mcp::string, python_text::quote, workbook_output::explain_no_hard_links, xero_csv::file_error,
};

pub(crate) struct Workspace {
    root: PathBuf,
    dir: Dir,
}

impl Workspace {
    pub(crate) fn open(folder: &Path) -> io::Result<Self> {
        let root = folder.canonicalize()?;
        let dir = crate::workspace_storage::open_root(&root)?;
        Ok(Self { root, dir })
    }

    pub(crate) fn directory(&self) -> &Dir {
        &self.dir
    }

    pub(crate) fn linked_metadata(&self, path: &Path) -> io::Result<Metadata> {
        let mut resolved = PathBuf::new();
        self.resolve(&mut resolved, path, &mut 40)?;
        self.dir.metadata(if resolved.as_os_str().is_empty() {
            Path::new(".")
        } else {
            &resolved
        })
    }

    pub(crate) fn path(&self, value: Option<&RawValue>, label: &str) -> Result<PathBuf, String> {
        let value = string(value)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| {
                format!("{label} must be a non-empty path relative to the server folder")
            })?;
        let path = Path::new(&value);
        if path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_))) {
            return Err(format!(
                "{label} must be relative to the server folder, not {}",
                quote(&value)
            ));
        }
        let mut resolved = PathBuf::new();
        self.resolve(&mut resolved, path, &mut 40)
            .map_err(|error| {
                if error
                    .get_ref()
                    .is_some_and(|source| source.to_string() == OUTSIDE)
                {
                    format!("{label} {} leaves the server folder", quote(&value))
                } else {
                    format!("{label} {}: {error}", quote(&value))
                }
            })?;
        Ok(resolved)
    }

    pub(crate) fn resolve_parent(&self, resolved: &mut PathBuf) -> io::Result<()> {
        if resolved.as_os_str().is_empty() {
            return Err(outside());
        }
        match self.dir.symlink_metadata(&*resolved) {
            Ok(meta) if !meta.is_dir() => {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    "a path component is not a directory",
                ));
            }
            Ok(_) => {}
            // Python resolves missing prefixes for paths whose
            // eventual destination need not exist yet.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        resolved.pop();

        Ok(())
    }

    fn resolve_link(
        &self,
        resolved: &mut PathBuf,
        candidate: &Path,
        links: &mut usize,
    ) -> io::Result<()> {
        *links = links.checked_sub(1).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "too many symbolic links")
        })?;
        let target = self.dir.read_link_contents(candidate)?;
        if target.has_root() || matches!(target.components().next(), Some(Component::Prefix(_))) {
            let inside = self.absolute_within(&target).ok_or_else(outside)?;
            resolved.clear();
            self.resolve(resolved, &inside, links)
        } else {
            self.resolve(resolved, &target, links)
        }
    }

    fn resolve(&self, resolved: &mut PathBuf, path: &Path, links: &mut usize) -> io::Result<()> {
        for part in path.components() {
            let name = match part {
                Component::CurDir => continue,
                Component::ParentDir => {
                    self.resolve_parent(resolved)?;
                    continue;
                }
                Component::Normal(name) => name,
                _ => return Err(outside()),
            };
            #[cfg(windows)]
            crate::workspace_windows::check_name(name)?;
            let candidate = resolved.join(name);
            match self.dir.symlink_metadata(&candidate) {
                Ok(meta) if meta.is_symlink() => {
                    self.resolve_link(resolved, &candidate, links)?;
                }
                Ok(_) => resolved.push(name),
                Err(error) if error.kind() == io::ErrorKind::NotFound => resolved.push(name),
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub(crate) fn read(&self, path: &Path) -> io::Result<(String, Handle)> {
        require_regular_file(self.dir.symlink_metadata(path)?.is_file())?;
        let mut file = self.dir.open(path)?.into_std();
        require_regular_file(file.metadata()?.is_file())?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        Ok((text, Handle::from_file(file)?))
    }

    pub(crate) fn exists(&self, path: &Path) -> io::Result<bool> {
        match self.dir.symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Name the folder that holds a path already resolved by [Self::path].
    pub(crate) fn folder(&self, path: &Path) -> PathBuf {
        let mut folder = self.root.join(path);
        folder.pop();
        folder
    }

    pub(crate) fn stage(&self, path: &Path) -> io::Result<Staged> {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a destination file name",
            ));
        };
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        self.dir.create_dir_all(parent)?;
        let parent = self.dir.open_dir(parent)?;
        Staged::new(parent, name.to_owned())
    }

    #[cfg(not(windows))]
    fn absolute_within(&self, target: &Path) -> Option<PathBuf> {
        target.strip_prefix(&self.root).ok().map(Path::to_owned)
    }

    #[cfg(windows)]
    fn absolute_within(&self, target: &Path) -> Option<PathBuf> {
        use std::path::Prefix;

        let target = ordinary_windows_path(target);
        let root = ordinary_windows_path(&self.root);
        if let Ok(relative) = target.strip_prefix(&root) {
            return Some(relative.to_owned());
        }
        let mut parts = target.components();
        let mut spelling = PathBuf::new();
        for segment in root.components() {
            let actual = parts.next()?;
            match (segment, actual) {
                (Component::Prefix(expected), Component::Prefix(found))
                    if expected == found
                        || matches!(
                            (expected.kind(), found.kind()),
                            (Prefix::Disk(x), Prefix::Disk(y))
                                | (Prefix::VerbatimDisk(x), Prefix::VerbatimDisk(y))
                                if x.eq_ignore_ascii_case(&y)
                        ) => {}
                (Component::RootDir, Component::RootDir)
                | (Component::Normal(_), Component::Normal(_)) => {}
                _ => return None,
            }
            spelling.push(actual.as_os_str());
        }
        // Compare directory identity for Windows case and 8.3 short-name
        // aliases. File access stays relative to the root capability opened
        // at server startup.
        let alias = Handle::from_path(spelling).ok()?;
        let actual = Handle::from_file(self.dir.try_clone().ok()?.into_std_file()).ok()?;
        (alias == actual).then(|| parts.as_path().to_owned())
    }
}

#[cfg(windows)]
fn ordinary_windows_path(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_owned();
    };
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text
        .strip_prefix(r"\\?\")
        .filter(|rest| rest.as_bytes().get(1..3) == Some(br":\"))
    {
        PathBuf::from(rest)
    } else {
        path.to_owned()
    }
}

pub(crate) const STAGING_PREFIX: &str = ".fpa-mcp-";

pub(crate) fn staging_directory(parent: &Dir) -> io::Result<(String, Dir)> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    let name = format!("{STAGING_PREFIX}{:032x}", u128::from_le_bytes(bytes));
    let builder = DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use cap_std::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    parent.create_dir_with(&name, &builder)?;
    let dir = open_staged_dir(parent, &name)?;
    Ok((name, dir))
}

pub(crate) fn open_staged_dir(parent: &Dir, name: &str) -> io::Result<Dir> {
    match parent.open_dir_nofollow(name) {
        Ok(dir) => Ok(dir),
        Err(error) => {
            let _ = parent.remove_dir(name);
            Err(error)
        }
    }
}

fn require_regular_file(is_file: bool) -> io::Result<()> {
    if !is_file {
        return Err(regular_file());
    }
    Ok(())
}

fn outside() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, OUTSIDE)
}

const OUTSIDE: &str = "path leaves the server folder";

fn regular_file() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "expected a regular file")
}

pub(crate) struct Staged {
    temporary: Option<Dir>,
    directory_name: String,
    parent: Dir,
    name: OsString,
}

const PAYLOAD: &str = "output";

impl Staged {
    pub(crate) fn new(parent: Dir, name: OsString) -> io::Result<Self> {
        let (directory_name, temporary) = staging_directory(&parent)?;
        Ok(Self {
            temporary: Some(temporary),
            directory_name,
            parent,
            name,
        })
    }

    fn temporary(&self) -> &Dir {
        self.temporary
            .as_ref()
            .expect("the staging directory is open until drop")
    }

    pub(crate) fn open(&self) -> io::Result<std::fs::File> {
        self.temporary()
            .open_with(
                PAYLOAD,
                OpenOptions::new().read(true).write(true).create_new(true),
            )
            .map(cap_std::fs::File::into_std)
    }

    fn target(&self) -> io::Result<Option<Metadata>> {
        match self.parent.symlink_metadata(&self.name) {
            Ok(meta) if meta.is_file() => Ok(Some(meta)),
            Ok(_) => Err(regular_file()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn check_inputs(&self, inputs: &[(Handle, &str)]) -> io::Result<()> {
        if let Some(meta) = self.target()? {
            #[cfg(unix)]
            let matches = {
                use cap_std::fs::MetadataExt;
                |handle: &Handle| (meta.dev(), meta.ino()) == (handle.dev(), handle.ino())
            };
            #[cfg(not(unix))]
            let destination = Handle::from_file(self.parent.open(&self.name)?.into_std())?;
            #[cfg(not(unix))]
            let matches = |handle: &Handle| *handle == destination;
            for (handle, message) in inputs {
                if matches(handle) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        (*message).to_owned(),
                    ));
                }
            }
            #[cfg(unix)]
            self.temporary()
                .set_permissions(PAYLOAD, meta.permissions())?;
            #[cfg(not(unix))]
            let _ = meta;
        }
        Ok(())
    }

    pub(crate) fn replace(self) -> io::Result<()> {
        self.publish(true)
    }

    pub(crate) fn publish_new(&self) -> io::Result<()> {
        self.temporary()
            .hard_link(PAYLOAD, &self.parent, &self.name)
            .map_err(explain_no_hard_links)
    }

    pub(crate) fn publish(&self, replace: bool) -> io::Result<()> {
        if replace {
            self.target()?;
            let renamed = self.temporary().rename(PAYLOAD, &self.parent, &self.name);
            #[cfg(windows)]
            let renamed = renamed.map_err(|error| {
                use cap_std::fs::OpenOptionsExt;

                let mut options = OpenOptions::new();
                options.access_mode(DELETE).follow(FollowSymlinks::No);
                explain_open_file(error, self.parent.open_with(&self.name, &options))
            });
            renamed
        } else {
            self.publish_new()
        }
    }

    #[cfg(unix)]
    pub(crate) fn keep_ordinary_permissions(&self) -> io::Result<()> {
        use cap_std::fs::PermissionsExt;

        let mut permissions = self.temporary().symlink_metadata(PAYLOAD)?.permissions();
        permissions.set_mode(permissions.mode() & 0o777);
        self.temporary().set_permissions(PAYLOAD, permissions)
    }

    pub(crate) fn publish_pair(
        &self,
        previous: Option<Self>,
        next: &Self,
        replace_next: bool,
        directory: &Path,
        next_directory: &Path,
    ) -> io::Result<()> {
        let ours = self.publish_at(directory, previous.is_some())?;
        if let Err(error) = next.publish_at(next_directory, replace_next) {
            return Err(self.rollback_pair(previous, &ours, error));
        }
        Ok(())
    }

    pub(crate) fn rollback_pair(
        &self,
        previous: Option<Self>,
        ours: &Handle,
        error: io::Error,
    ) -> io::Error {
        if let Some(mut backup) = previous {
            if let Err(rollback) = self
                .check_installed(ours)
                .and_then(|()| backup.publish(true))
            {
                drop(backup.temporary.take());
                return io::Error::other(format!(
                    "{error}. Could not restore {}: {rollback}. The previous file remains in {}/{PAYLOAD}",
                    self.name.to_string_lossy(),
                    backup.directory_name
                ));
            }
        } else if let Err(rollback) = self.remove_own_file(ours) {
            return io::Error::other(format!(
                "{error}. Could not remove the newly published {}: {rollback}",
                self.name.to_string_lossy()
            ));
        }
        error
    }

    pub(crate) fn publish_at(&self, _directory: &Path, replace: bool) -> io::Result<Handle> {
        let staged = self.temporary().open(PAYLOAD)?;
        #[cfg(windows)]
        if !replace {
            return crate::workspace_storage::publish_new_windows(
                &self.parent,
                _directory,
                &self.name,
                &mut staged.into_std(),
            );
        }
        let handle = Handle::from_file(staged.into_std())?;
        self.publish(replace)?;
        Ok(handle)
    }

    pub(crate) fn install_new(
        &self,
        directory: &Path,
        path: &Path,
        publish_workbook: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let named = |error| file_error(path, error);
        let ours = self.publish_at(directory, false).map_err(named)?;
        // Concurrent tool calls can create YAML, but only a new .xlsx name
        // can replace a file. Inspect the published file before removing it.
        publish_workbook().map_err(|error| match self.remove_own_file(&ours) {
            Ok(()) => error,
            Err(rollback) => format!(
                "{error}. Could not remove the new config: {}",
                named(rollback)
            ),
        })
    }

    fn remove_own_file(&self, ours: &Handle) -> io::Result<()> {
        if self.target()?.is_none() {
            return Ok(());
        }
        self.check_installed(ours)?;
        self.parent.remove_file(&self.name)
    }

    fn check_installed(&self, ours: &Handle) -> io::Result<()> {
        let file = self.parent.open_with(
            &self.name,
            OpenOptions::new().read(true).follow(FollowSymlinks::No),
        )?;
        let current = Handle::from_file(file.into_std())?;
        if &current != ours {
            return Err(io::Error::other("the output changed during publication"));
        }
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if let Some(directory) = self.temporary.take() {
            let _ = directory.remove_file(PAYLOAD);
            let _ = directory.remove_open_dir();
        }
    }
}

#[cfg(test)]
#[path = "mcp_workspace_tests.rs"]
mod tests;
