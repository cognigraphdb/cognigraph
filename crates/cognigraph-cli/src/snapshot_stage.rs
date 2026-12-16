//! The private copy of a snapshot that both import passes read, and what went
//! wrong when it could not be made.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

/// What went wrong with the private copy or the key check, with the
/// directory they are written to.
pub(super) fn temporary_failure(error: &io::Error) -> String {
    format!(
        "write to the temporary directory {}: {error}. Set TMPDIR to a directory with room for it",
        std::env::temp_dir().display()
    )
}

/// Both passes must see identical bytes even if a rolling backup is
/// replaced. Capture one descriptor and reject changes during its copy.
pub(super) fn stage(path: Option<&Path>) -> Result<File, String> {
    // Opened first: a missing file is the more useful thing to report.
    let input = path
        .map(|path| File::open(path).map_err(|e| format!("read {}: {e}", path.display())))
        .transpose()?;
    let mut copy = tempfile::tempfile()
        .map_err(|e| format!("copy the snapshot: {}", temporary_failure(&e)))?;
    match path.zip(input) {
        Some((path, mut input)) => {
            copy_unchanged(&path.display().to_string(), &mut input, &mut copy)?
        }
        None => {
            copy_all("standard input", &mut io::stdin().lock(), &mut copy)?;
        }
    }
    Ok(copy)
}

/// Copy `input` and refuse it if it changed meanwhile.
fn copy_unchanged(name: &str, input: &mut File, copy: &mut impl Write) -> Result<(), String> {
    let describe = |input: &File| input.metadata().map_err(|e| format!("read {name}: {e}"));
    let before = describe(input)?;
    // One byte more than the file had proves that it grew. Without the limit
    // a file that keeps growing is followed for ever.
    let limit = if before.is_file() {
        before.len().saturating_add(1)
    } else {
        u64::MAX
    };
    let copied = copy_all(name, &mut Read::by_ref(input).take(limit), copy)?;
    let after = describe(input)?;
    if before.is_file()
        && (copied != before.len()
            || copied != after.len()
            || before.modified().ok() != after.modified().ok())
    {
        return Err(format!(
            "{name} changed while it was being copied. Nothing was imported. \
             Retry when nothing writes to it"
        ));
    }
    Ok(())
}

/// `io::copy`, with a failed read told apart from a failed write.
fn copy_all(name: &str, input: &mut impl Read, copy: &mut impl Write) -> Result<u64, String> {
    let mut buffer = vec![0; 256 * 1024];
    let mut copied = 0;
    loop {
        let read = match input.read(&mut buffer) {
            Ok(0) => return Ok(copied),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(format!("read {name}: {error}")),
        };
        copy.write_all(&buffer[..read])
            .map_err(|e| format!("copy the snapshot: {}", temporary_failure(&e)))?;
        copied += read as u64;
    }
}

#[cfg(test)]
#[path = "snapshot_stage_tests.rs"]
mod tests;
