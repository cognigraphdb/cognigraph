//! The files of a move: the new one is made like the old one, and what a
//! stopped move left is removed.

use std::ffi::OsString;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use cognigraph_core::Result;

use crate::storage::store_err;

/// The file that a move of the store at `path` writes.
pub(super) fn upgrade_path(path: &Path) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(".upgrade");
    name.into()
}

/// Removes what a stopped move left beside a store that is moved no more, such
/// as a new one in the place of the old. It has the documents of that.
pub(super) fn remove_leftover(path: &Path) {
    let beside = fs::canonicalize(path).map(|path| upgrade_path(&path));
    match beside.and_then(fs::remove_file) {
        Ok(()) => tracing::info!("removed what a stopped move left of {}", path.display()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => tracing::warn!(
            "what a stopped move left of {} could not be removed: {error}",
            path.display()
        ),
    }
}

/// Creates an empty file at `beside` that who may use the old one may use, in
/// the place of what a stopped move left there.
pub(super) fn create_like(old: &Metadata, beside: &Path) -> io::Result<()> {
    match fs::remove_file(beside) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(beside)?;
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::MetadataExt;
        let kept = keep_owner((old.uid(), old.gid()), &file, beside)?;
        permissions_for(old.permissions(), kept)
    };
    #[cfg(not(unix))]
    let permissions = old.permissions();
    file.set_permissions(permissions)
}

/// Gives the new file at `beside` the owner and the group of the old one, or
/// the group alone, and says whether it has that. Only an administrator can
/// give a file to someone else; whoever moves the store can use it all the same.
#[cfg(unix)]
pub(super) fn keep_owner(old: (u32, u32), file: &File, beside: &Path) -> io::Result<bool> {
    use std::os::unix::fs::{MetadataExt, fchown};
    let (owner, group) = old;
    let has = || file.metadata().map(|new| (new.uid(), new.gid()));
    if has()? != old
        && let Err(error) = fchown(file, Some(owner), Some(group))
    {
        let _ = fchown(file, None, Some(group));
        let (its_owner, its_group) = has()?;
        tracing::warn!(
            "{} is of user {its_owner} and group {its_group}, and the store of {owner} and \
             {group}: {error}",
            beside.display()
        );
        return Ok(its_group == group);
    }
    Ok(true)
}

/// Those of the old file, without the rights of its group if that is not the
/// group of the new one.
#[cfg(unix)]
pub(super) fn permissions_for(old: fs::Permissions, has_group: bool) -> fs::Permissions {
    use std::os::unix::fs::PermissionsExt;
    let mode = old.mode();
    fs::Permissions::from_mode(if has_group { mode } else { mode & !0o070 })
}

pub(super) fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    if let Some(directory) = path.parent() {
        let written = File::open(directory).and_then(|directory| directory.sync_all());
        written.map_err(|error| store_err(format!("{}: {error}", directory.display())))?;
    }
    Ok(())
}
