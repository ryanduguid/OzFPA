//! Keep directory operations on the Windows folder the caller selected.

use std::{
    ffi::OsStr,
    io,
    path::{Component, Path, PathBuf, Prefix},
};

use cap_std::fs::Dir;
use same_file::Handle;

fn invalid_root() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected a workspace directory on a verifiable Windows drive",
    )
}

pub(crate) fn check_name(name: &OsStr) -> io::Result<()> {
    let bytes = name.as_encoded_bytes();
    if bytes.contains(&b':')
        || matches!(bytes.last(), Some(b'.' | b' '))
        || crate::workspace_learning::windows_device_name(bytes)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a file or directory name",
        ));
    }
    Ok(())
}

fn local_path(canonical: &Path) -> io::Result<PathBuf> {
    // cap-primitives 4.0.3 strips the verbatim prefix before enumeration.
    // That turns a UNC path into a relative path. Only drive paths survive.
    let mut parts = canonical.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(invalid_root());
    };
    let (Prefix::VerbatimDisk(drive) | Prefix::Disk(drive)) = prefix.kind() else {
        return Err(invalid_root());
    };
    let mut local = PathBuf::from(format!("{}:\\", char::from(drive)));
    for part in parts {
        if let Component::Normal(name) = part {
            check_name(name)?;
            local.push(name);
        }
    }
    Ok(local)
}

pub(crate) fn verify_root(path: &Path, dir: &Dir) -> io::Result<()> {
    let local = local_path(&path.canonicalize()?)?;
    let opened = Handle::from_file(dir.try_clone()?.into_std_file())?;
    if !Handle::from_path(local).is_ok_and(|ordinary| ordinary == opened) {
        return Err(invalid_root());
    }
    Ok(())
}

pub(crate) fn check_creation(path: &Path) -> io::Result<()> {
    // Check missing names and the resolved parent before creating any folders.
    for part in path.components() {
        if let Component::Normal(name) = part {
            check_name(name)?;
        }
    }
    let absolute = std::path::absolute(path)?;
    if let Some(Component::Prefix(prefix)) = absolute.components().next()
        && !matches!(prefix.kind(), Prefix::VerbatimDisk(_) | Prefix::Disk(_))
    {
        return Err(invalid_root());
    }
    for parent in absolute.ancestors() {
        match parent.canonicalize() {
            Ok(resolved) => return local_path(&resolved).map(|_| ()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
    }
    Err(invalid_root())
}
