use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, Metadata, OpenOptions},
};

use crate::{
    mcp_workspace::Staged,
    workspace_admin::{MEMORY, print_error},
};
const LOCK_FILE: &str = ".registry.lock";

pub(crate) fn entry_name(entry: &cap_std::fs::DirEntry) -> Option<String> {
    let name = entry.file_name().into_string().ok()?;
    #[cfg(windows)]
    crate::workspace_windows::check_name(name.as_ref()).ok()?;
    Some(name)
}

pub(crate) fn open_root(path: &Path) -> io::Result<Dir> {
    let dir = Dir::open_ambient_dir(path, ambient_authority())?;
    #[cfg(windows)]
    crate::workspace_windows::verify_root(path, &dir)?;
    Ok(dir)
}

pub(crate) fn create_root(path: &Path) -> io::Result<Dir> {
    #[cfg(windows)]
    match open_root(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            crate::workspace_windows::check_creation(path)?;
        }
        result => return result,
    }
    fs::create_dir_all(path)?;
    open_root(path)
}

pub(crate) struct WorkspaceStorage {
    pub(crate) root: Dir,
    pub(crate) memory: Dir,
}

impl WorkspaceStorage {
    pub(crate) fn open(root: &Path) -> io::Result<Option<Self>> {
        let root = match open_root(root) {
            Ok(root) => root,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        Self::from_root(root)
    }

    pub(crate) fn from_root(root: Dir) -> io::Result<Option<Self>> {
        let meta = match root.symlink_metadata(MEMORY) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        check_plain(&meta, MEMORY)?;
        if !meta.is_dir() {
            return Ok(None);
        }
        let memory = open_directory(&root, Path::new(MEMORY))?;
        Ok(Some(Self { root, memory }))
    }

    pub(crate) fn create(root: &Path) -> io::Result<(Self, bool)> {
        let root = create_root(root)?;
        let created = make_directory(&root, MEMORY)?;
        let memory = open_directory(&root, Path::new(MEMORY))?;
        Ok((Self { root, memory }, created))
    }

    pub(crate) fn lock(&self) -> io::Result<File> {
        let file = open_regular(&self.memory, LOCK_FILE, true)?;
        file.lock()?;
        Ok(file)
    }

    fn read_lock(&self) -> io::Result<Option<File>> {
        match open_regular(&self.memory, LOCK_FILE, false) {
            Ok(file) => {
                file.lock_shared()?;
                Ok(Some(file))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn read_consistent<T>(
        &self,
        read: impl Fn() -> Result<T, String>,
    ) -> Result<T, String> {
        if let Some(_lock) = self.read_lock().map_err(|error| error.to_string())? {
            return read();
        }
        let result = read();
        // A copied workspace may have no lock until its first native write.
        // If that writer appeared while we read, discard the unlocked result.
        if let Some(_lock) = self.read_lock().map_err(|error| error.to_string())? {
            read()
        } else {
            result
        }
    }
}

pub(crate) fn check_plain(meta: &Metadata, name: &str) -> io::Result<()> {
    #[cfg(windows)]
    let reparse = {
        use cap_std::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse = false;
    if meta.is_symlink() || reparse {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("workspace paths must not contain symlinks or reparse points: {name}"),
        ));
    }
    Ok(())
}

fn make_directory(parent: &Dir, name: &str) -> io::Result<bool> {
    #[cfg(windows)]
    crate::workspace_windows::check_name(name.as_ref())?;
    match parent.create_dir(name) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn open_directory(parent: &Dir, name: &Path) -> io::Result<Dir> {
    #[cfg(windows)]
    crate::workspace_windows::check_name(name.as_os_str())?;
    let label = name.to_string_lossy();
    check_plain(&parent.symlink_metadata(name)?, &label)?;
    let opened = parent.open_dir_nofollow(name)?;
    check_plain(&opened.dir_metadata()?, &label)?;
    Ok(opened)
}

pub(crate) fn folder(root: &Dir, components: &[&str], create: bool) -> io::Result<Dir> {
    let mut opened = None;
    for name in components {
        let parent = opened.as_ref().unwrap_or(root);
        if create {
            make_directory(parent, name)?;
        }
        opened = Some(open_directory(parent, Path::new(name))?);
    }
    opened.map_or_else(|| root.try_clone(), Ok)
}

pub(crate) fn existing_folder(root: &Dir, components: &[&str]) -> io::Result<Option<Dir>> {
    match folder(root, components, false) {
        Ok(directory) => Ok(Some(directory)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn require_regular(meta: &Metadata, name: &str) -> io::Result<()> {
    check_plain(meta, name)?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("workspace path is not a regular file: {name}"),
        ));
    }
    Ok(())
}

fn existing_file(parent: &Dir, name: &str) -> io::Result<bool> {
    match parent.symlink_metadata(name) {
        Ok(meta) => {
            require_regular(&meta, name)?;
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn open_regular(parent: &Dir, name: &str, create: bool) -> io::Result<File> {
    if !existing_file(parent, name)? && !create {
        return Err(io::ErrorKind::NotFound.into());
    }
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(create)
        .create(create)
        .follow(FollowSymlinks::No);
    let file = parent.open_with(name, &options)?;
    require_regular(&file.metadata()?, name)?;
    Ok(file.into_std())
}

pub(crate) fn read(root: &Dir, dirs: &[&str], name: &str) -> io::Result<Option<String>> {
    let file = if dirs.is_empty() {
        open_regular(root, name, false)
    } else {
        folder(root, dirs, false).and_then(|parent| open_regular(&parent, name, false))
    };
    match file {
        Ok(mut file) => {
            let mut text = String::new();
            file.read_to_string(&mut text)?;
            Ok(Some(text))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

type Record = (String, Result<String, String>);

pub(crate) fn read_records(
    memory: &Dir,
    folder: &str,
    suffix: &str,
) -> Result<impl Iterator<Item = Record>, String> {
    let records = existing_folder(memory, &[folder])
        .map_err(print_error)?
        .map(|directory| records_in(directory, suffix))
        .transpose()?;
    Ok(records.into_iter().flatten())
}

// Sort the names once. Read each document only when its caller needs it.
pub(crate) fn records_in(
    directory: Dir,
    suffix: &str,
) -> Result<impl Iterator<Item = Record>, String> {
    Ok(record_names(&directory, suffix)?
        .into_iter()
        .map(move |name| {
            let result = read_record(&directory, &name);
            (name, result)
        }))
}

pub(crate) fn read_record(directory: &Dir, name: &str) -> Result<String, String> {
    read(directory, &[], name)
        .map_err(print_error)?
        .ok_or_else(|| format!("record not found: {name}"))
}

pub(crate) fn record_names(directory: &Dir, suffix: &str) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for entry in directory.entries().map_err(print_error)? {
        let name = entry.map_err(print_error)?.file_name();
        let bytes = name.as_encoded_bytes();
        let suffix = suffix.as_bytes();
        if bytes
            .get(bytes.len().saturating_sub(suffix.len())..)
            .is_some_and(|end| {
                #[cfg(windows)]
                {
                    end.eq_ignore_ascii_case(suffix)
                }
                #[cfg(not(windows))]
                {
                    end == suffix
                }
            })
        {
            names.push(
                name.into_string()
                    .map_err(|_| "workspace record filename is not UTF-8")?,
            );
        }
    }
    #[cfg(windows)]
    names.sort_by_cached_key(|name| name.to_lowercase());
    #[cfg(not(windows))]
    names.sort();
    Ok(names)
}

pub(crate) fn require_writable(parent: &Dir, name: &str) -> io::Result<()> {
    let options = &mut OpenOptions::new();
    options.write(true).follow(FollowSymlinks::No);
    require_regular(&parent.open_with(name, options)?.metadata()?, name)
}

pub(crate) fn write(
    root: &Dir,
    root_path: &Path,
    dirs: &[&str],
    name: &str,
    text: &str,
    replace: bool,
) -> io::Result<()> {
    let mode = if replace {
        WriteMode::Replace
    } else {
        WriteMode::Seed
    };
    write_file(root, root_path, dirs, name, text, mode)
}

pub(crate) fn write_new(
    root: &Dir,
    root_path: &Path,
    dirs: &[&str],
    name: &str,
    text: &str,
) -> io::Result<()> {
    write_file(root, root_path, dirs, name, text, WriteMode::New)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteMode {
    Seed,
    New,
    Replace,
}

fn write_file(
    root: &Dir,
    _root_path: &Path,
    dirs: &[&str],
    name: &str,
    text: &str,
    mode: WriteMode,
) -> io::Result<()> {
    let parent = folder(root, dirs, true)?;
    if existing_file(&parent, name)? {
        match mode {
            WriteMode::Seed => return Ok(()),
            WriteMode::New => return Err(io::ErrorKind::AlreadyExists.into()),
            WriteMode::Replace => {}
        }
    }
    #[cfg(windows)]
    if mode != WriteMode::Replace {
        let directory = dirs
            .iter()
            .fold(_root_path.to_owned(), |path, part| path.join(part));
        let text = text.replace('\n', "\r\n");
        return publication_result(
            publish_new_windows(&parent, &directory, name.as_ref(), &mut text.as_bytes())
                .map(|_| ()),
            mode,
        );
    }
    let staged = stage_text(parent, name, text)?;
    if mode == WriteMode::Replace {
        staged.check_inputs(&[])?;
        staged.replace()
    } else {
        publication_result(staged.publish_new(), mode)
    }
}

pub(crate) fn stage_text(parent: Dir, name: &str, text: &str) -> io::Result<Staged> {
    let staged = Staged::new(parent, name.into())?;
    let mut output = staged.open()?;
    #[cfg(windows)]
    output.write_all(text.replace("\n", "\r\n").as_bytes())?;
    #[cfg(not(windows))]
    output.write_all(text.as_bytes())?;
    output.sync_all()?;
    Ok(staged)
}

pub(crate) fn stage_previous(parent: &Dir, name: &str) -> io::Result<Staged> {
    let mut previous = open_regular(parent, name, false)?;
    let staged = Staged::new(parent.try_clone()?, name.into())?;
    let mut output = staged.open()?;
    io::copy(&mut previous, &mut output)?;
    output.set_permissions(previous.metadata()?.permissions())?;
    output.sync_all()?;
    Ok(staged)
}

pub(crate) fn publication_result(result: io::Result<()>, mode: WriteMode) -> io::Result<()> {
    match result {
        Err(error) if mode == WriteMode::Seed && error.kind() == io::ErrorKind::AlreadyExists => {
            Ok(())
        }
        result => result,
    }
}

#[cfg(windows)]
pub(crate) fn publish_new_windows(
    parent: &Dir,
    directory: &Path,
    name: &std::ffi::OsStr,
    content: &mut impl Read,
) -> io::Result<same_file::Handle> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    use same_file::Handle;

    const SHARE_READ_WRITE: u32 = 3;
    const OPEN_DIRECTORY_NOFOLLOW: u32 = 0x0220_0000;
    const REPARSE_POINT: u32 = 0x400;
    // Pin the directory's name while tempfile uses it for an exclusive
    // rename. A hard link whose original name was removed can block a later
    // replacement on Windows.
    let pin = fs::OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ_WRITE)
        .custom_flags(OPEN_DIRECTORY_NOFOLLOW)
        .open(directory)?;
    if pin.metadata()?.file_attributes() & REPARSE_POINT != 0
        || Handle::from_file(pin.try_clone()?)?
            != Handle::from_file(parent.try_clone()?.into_std_file())?
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "workspace directory changed",
        ));
    }
    let mut staged = tempfile::Builder::new()
        .prefix(".registry-")
        .tempfile_in(directory)?;
    io::copy(content, &mut staged)?;
    staged.as_file().sync_all()?;
    let handle = Handle::from_file(staged.as_file().try_clone()?)?;
    staged
        .persist_noclobber(directory.join(name))
        .map_err(|error| error.error)?;
    Ok(handle)
}

pub(crate) fn has_file(root: &Dir, dirs: &[&str], name: &str) -> io::Result<bool> {
    match folder(root, dirs, false) {
        Ok(parent) => existing_file(&parent, name),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn history_reads_contents_only_when_visiting_each_name() {
        let root = tempfile::tempdir().unwrap();
        let directory = Dir::open_ambient_dir(root.path(), ambient_authority()).unwrap();
        fs::write(root.path().join("b.md"), b"original").unwrap();
        fs::write(root.path().join("a.md"), b"first").unwrap();
        let mut entries = records_in(directory, ".md").unwrap();
        assert_eq!(entries.next().unwrap(), ("a.md".into(), Ok("first".into())));
        fs::write(root.path().join("b.md"), b"now").unwrap();
        assert_eq!(entries.next().unwrap(), ("b.md".into(), Ok("now".into())));
        assert!(entries.next().is_none());
    }

    #[test]
    fn a_read_retries_if_a_copied_workspace_gains_its_first_lock() {
        let root = tempfile::tempdir().unwrap();
        let (workspace, _) = WorkspaceStorage::create(root.path()).unwrap();
        assert!(!root.path().join(MEMORY).join(LOCK_FILE).exists());
        assert_eq!(
            workspace.read_consistent(|| Ok("before")).unwrap(),
            "before"
        );
        assert!(!root.path().join(MEMORY).join(LOCK_FILE).exists());
        let first = Cell::new(true);
        let evidence = workspace.read_consistent(|| {
            if first.replace(false) {
                drop(workspace.lock().unwrap());
                return Err("bundle in transit".into());
            }
            Ok("published")
        });
        assert_eq!(evidence.unwrap(), "published");
    }
}
