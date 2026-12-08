//! Path checks, source fingerprints, staging and no-overwrite publication.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::report::SourceFile;

/// A staging directory owned by this invocation; removed on drop, never
/// anything else.
pub(crate) struct Staging {
    pub dir: PathBuf,
}

impl Staging {
    /// Beside `output`, for a dry run as for an import: on the filesystem
    /// the import fills (publication is a link), never in a shared temporary
    /// directory. The directory is created owner-only and the store file is
    /// created owner-only inside it before the store opens it, so a run that
    /// is killed leaves nothing other users can read.
    pub fn create(output: &Path) -> io::Result<Self> {
        Self::create_for(output, "import")
    }

    /// As [`Self::create`], with `purpose` in the directory name
    /// (`.{name}.cg-{purpose}-{uuid}`).
    pub fn create_for(output: &Path, purpose: &str) -> io::Result<Self> {
        let name = output
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = output.with_file_name(format!(".{name}.cg-{purpose}-{}", uuid::Uuid::new_v4()));
        private_dir(&dir)?;
        let staging = Self { dir };
        private_file(&staging.store())?;
        Ok(staging)
    }

    pub fn store(&self) -> PathBuf {
        self.dir.join("store.redb")
    }
}

#[cfg(unix)]
fn private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(dir)
}

#[cfg(not(unix))]
fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir(dir)
}

#[cfg(unix)]
fn private_file(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map(drop)
}

#[cfg(not(unix))]
fn private_file(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Give the closed staging store the mode any new file gets under this
/// process's umask, which is what the store had before staging was made
/// owner-only. A probe file in the owner-only staging directory shows it.
#[cfg(unix)]
fn release_mode(store: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let probe = store.with_file_name(format!(".mode-probe-{}", uuid::Uuid::new_v4()));
    let mode = File::create(&probe).and_then(|f| f.metadata());
    let _ = fs::remove_file(&probe);
    let mode = mode?.permissions().mode() & 0o777;
    fs::set_permissions(store, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn release_mode(_store: &Path) -> io::Result<()> {
    Ok(())
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Refusals that are usage errors (exit 2): nothing is read or created.
pub(crate) fn check_paths(dump: &Path, output: &Path, report: Option<&Path>) -> Result<(), String> {
    if !dump.is_dir() {
        return Err(format!("{} is not a directory", dump.display()));
    }
    match fs::symlink_metadata(output) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Ok(_) => {
            return Err(format!(
                "{} already exists; the importer never overwrites a store",
                output.display()
            ));
        }
        Err(e) => return Err(format!("{}: {e}", output.display())),
    }
    let parent = |path: &Path| match path.parent() {
        Some(p) if p.as_os_str().is_empty() => PathBuf::from("."),
        Some(p) => p.to_path_buf(),
        None => PathBuf::from("."),
    };
    let output_dir = parent(output)
        .canonicalize()
        .map_err(|e| format!("{}: {e}", parent(output).display()))?;
    let dump_dir = dump
        .canonicalize()
        .map_err(|e| format!("{}: {e}", dump.display()))?;
    if output_dir.starts_with(&dump_dir) {
        return Err("--output must not be inside the dump directory".into());
    }
    if let Some(report) = report {
        if !parent(report).is_dir() {
            return Err(format!(
                "report directory {} does not exist",
                parent(report).display()
            ));
        }
        let place = |path: &Path| -> Result<PathBuf, String> {
            let dir = parent(path)
                .canonicalize()
                .map_err(|e| format!("{}: {e}", parent(path).display()))?;
            Ok(dir.join(path.file_name().unwrap_or_default()))
        };
        if report == output || place(report)? == place(output)? {
            return Err("--report and --output must differ".into());
        }
    }
    Ok(())
}

fn sha256_file(path: &Path) -> io::Result<(u64, String)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    let mut bytes = 0u64;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        hasher.update(&buffer[..n]);
    }
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((bytes, digest))
}

pub(crate) fn fingerprint(dump: &Path, files: &[String]) -> io::Result<Vec<SourceFile>> {
    files
        .iter()
        .map(|name| {
            let (bytes, sha256) = sha256_file(&dump.join(name))?;
            Ok(SourceFile {
                path: name.clone(),
                bytes,
                sha256,
            })
        })
        .collect()
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    // Directory fsync makes the new name durable; not every platform allows it.
    match File::open(dir).and_then(|d| d.sync_all()) {
        Err(e) if e.kind() != io::ErrorKind::PermissionDenied => Err(e),
        _ => Ok(()),
    }
}

/// Make the closed staging store durable and give it the final name. A hard
/// link fails if `output` exists, so a store that appeared meanwhile is never
/// replaced.
pub(crate) fn publish(store: &Path, output: &Path) -> io::Result<()> {
    release_mode(store)?;
    link_new(store, output)
}

/// Make the closed staging store durable and link it at `output`, which
/// must not exist, keeping the store's mode.
pub(crate) fn link_new(store: &Path, output: &Path) -> io::Result<()> {
    File::open(store)?.sync_all()?;
    fs::hard_link(store, output)?;
    sync_dir(
        output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )
}

/// Write the report under a temporary name in its directory, then rename.
pub(crate) fn write_report(path: &Path, body: &[u8]) -> io::Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporary = path.with_file_name(format!(".{name}.tmp-{}", uuid::Uuid::new_v4()));
    let written = (|| {
        let mut file = File::create(&temporary)?;
        file.write_all(body)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}
