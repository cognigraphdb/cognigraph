//! `cognigraph export` writes the server's snapshot bytes as they arrive,
//! checking in the same pass that they form a complete snapshot the import
//! accepts, so the snapshot is never held in memory or re-encoded.

use std::io::{BufReader, Read, Write};

use sha2::{Digest, Sha256};

use crate::snapshot_parts::check_snapshot;

/// Copy `body` into `out` while checking it is a complete snapshot; returns
/// the SHA-256 of what was written. A failure of `out` is reported as such,
/// not as a malformed snapshot.
pub fn copy_checked_snapshot(body: impl Read, out: &mut impl Write) -> Result<[u8; 32], String> {
    let mut tee = Tee {
        body,
        out,
        hasher: Sha256::new(),
        write_error: None,
    };
    let checked = check_snapshot(BufReader::with_capacity(64 * 1024, &mut tee));
    if let Some(error) = tee.write_error.take() {
        return Err(format!("write snapshot: {error}"));
    }
    checked?;
    tee.out
        .flush()
        .map_err(|error| format!("write snapshot: {error}"))?;
    Ok(tee.hasher.finalize().into())
}

struct Tee<'a, R, W> {
    body: R,
    out: &'a mut W,
    hasher: Sha256,
    write_error: Option<std::io::Error>,
}

impl<R: Read, W: Write> Read for Tee<'_, R, W> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.body.read(buf)?;
        if let Err(error) = self.out.write_all(&buf[..read]) {
            let message = error.to_string();
            self.write_error = Some(error);
            return Err(std::io::Error::other(message));
        }
        self.hasher.update(&buf[..read]);
        Ok(read)
    }
}

#[cfg(test)]
#[path = "snapshot_export_tests.rs"]
mod tests;
