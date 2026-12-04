//! Finding and loading `.env` before the configuration is read (CG-115).
//!
//! A `.env` file that exists but cannot be read or parsed stops the start:
//! the loader applies the lines above a broken one and skips the rest, which
//! may be the line that enables authentication. A directory this process
//! cannot look into is not such a file. The container image starts in
//! `/home/nonroot`, which its runtime user may not search; refusing there
//! would stop every container start, so the search ends at that directory
//! as if it held no file, as the loader always did.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const FILE_NAME: &str = ".env";

/// Load the nearest `.env` at or above the working directory, if there is
/// one this process can see. `Err` names the file and what is wrong with it.
pub(crate) fn load() -> Result<(), String> {
    // No working directory (it was removed): there is nowhere to look.
    let Ok(start) = std::env::current_dir() else {
        return Ok(());
    };
    load_from(&start)
}

pub(crate) fn load_from(start: &Path) -> Result<(), String> {
    let Some(path) = find(start) else {
        return Ok(());
    };
    dotenvy::from_path(&path)
        .map_err(|error| format!("{} could not be read: {error}", path.display()))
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

#[cfg(test)]
#[path = "dotenv_file_tests.rs"]
mod tests;
