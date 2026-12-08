//! Finding and loading `.env` before the configuration is read.
//!
//! A `.env` file that exists but cannot be read or parsed stops the start:
//! the loader applies the lines above a broken one and skips the rest, which
//! may be the line that enables authentication. A directory this process
//! cannot look into is not such a file. The container image starts in
//! `/home/nonroot`, which its runtime user may not search; refusing there
//! would stop every container start, so the search ends at that directory
//! as if it held no file, as the loader always did.
//!
//! The file found may sit in any directory above the working directory, so
//! on Unix it is loaded only when this user or root owns it and neither its
//! group nor others may write it; otherwise another local user could choose
//! settings the operator did not set, such as where documents are sent.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const FILE_NAME: &str = ".env";

/// Load the nearest `.env` at or above the working directory, if there is
/// one this process can see, and return its path. `Err` names the file and
/// what is wrong with it.
pub(crate) fn load() -> Result<Option<PathBuf>, String> {
    // No working directory (it was removed): there is nowhere to look.
    let Ok(start) = std::env::current_dir() else {
        return Ok(None);
    };
    load_from(&start)
}

pub(crate) fn load_from(start: &Path) -> Result<Option<PathBuf>, String> {
    let Some(path) = find(start) else {
        return Ok(None);
    };
    trusted(&path)?;
    dotenvy::from_path(&path)
        .map_err(|error| format!("{} could not be read: {error}", path.display()))?;
    Ok(Some(path))
}

/// The nearest `.env` file at or above `start`. The search stops, finding
/// nothing, at a directory that cannot be searched; it never skips past one
/// to a file further up that the operator may not have meant.
pub(crate) fn find(start: &Path) -> Option<PathBuf> {
    for directory in start.ancestors() {
        let candidate = directory.join(FILE_NAME);
        match fs::metadata(&candidate) {
            Ok(metadata) if metadata.is_file() => return Some(candidate),
            // A directory called `.env`, or nothing there: look further up.
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    None
}

/// Whether the file found may be loaded: owned by this user or root, and
/// not writable by group or others.
#[cfg(unix)]
fn trusted(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path)
        .map_err(|error| format!("{} could not be read: {error}", path.display()))?;
    check_ownership(
        path,
        metadata.uid(),
        metadata.mode(),
        rustix::process::geteuid().as_raw(),
    )
}

#[cfg(not(unix))]
fn trusted(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
fn check_ownership(path: &Path, owner: u32, mode: u32, euid: u32) -> Result<(), String> {
    if owner != euid && owner != 0 {
        return Err(format!(
            "{} belongs to user {owner}, not to this user ({euid}) or root; \
             the server does not load another user's .env",
            path.display()
        ));
    }
    if mode & 0o022 != 0 {
        return Err(format!(
            "{} can be written by group or others (mode {:o}); \
             remove that permission (chmod go-w) or move the file",
            path.display(),
            mode & 0o777
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "dotenv_file_tests.rs"]
mod tests;
