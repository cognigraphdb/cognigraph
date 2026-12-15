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
    /// (`.cg-{purpose}-{uuid}`). A destination may already use every byte
    /// allowed for a single filename.
    pub fn create_for(output: &Path, purpose: &str) -> io::Result<Self> {
        let dir = output.with_file_name(format!(".cg-{purpose}-{}", uuid::Uuid::new_v4()));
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

/// Refusals that are usage errors (exit 2): nothing is read, and nothing is
/// left behind (a name probe in the output directory is removed at once).
///
/// The store and the report are kept apart from the dump directory and from
/// each other however they are spelled: directories are compared by
/// identity, so a symlink or another spelling of the dump on a filesystem
/// that folds case still names the dump, and two names in one directory are
/// compared the way that directory compares them.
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
    let output_dir = parent(output);
    if within(&output_dir, dump).map_err(|e| format!("{}: {e}", output_dir.display()))? {
        return Err("--output must not be inside the dump directory".into());
    }
    if let Some(report) = report {
        let report_dir = parent(report);
        if !report_dir.is_dir() {
            return Err(format!(
                "report directory {} does not exist",
                report_dir.display()
            ));
        }
        if within(&report_dir, dump).map_err(|e| format!("{}: {e}", report_dir.display()))? {
            return Err("--report must not be inside the dump directory".into());
        }
        if fs::metadata(report).is_ok_and(|m| m.is_dir()) {
            return Err(format!("--report {} is a directory", report.display()));
        }
        let same_dir = identity(&report_dir)
            .and_then(|r| Ok(r == identity(&output_dir)?))
            .map_err(|e| format!("{}: {e}", report_dir.display()))?;
        if same_dir
            && same_entry(
                &output_dir,
                report.file_name().unwrap_or_default(),
                output.file_name().unwrap_or_default(),
            )
            .map_err(|e| format!("{}: {e}", output_dir.display()))?
        {
            return Err("--report and --output must differ".into());
        }
    }
    Ok(())
}

fn parent(path: &Path) -> PathBuf {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// What makes two paths the same directory: device and inode where the
/// platform has them, the canonical path elsewhere.
#[cfg(unix)]
fn identity(path: &Path) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
fn identity(path: &Path) -> io::Result<PathBuf> {
    path.canonicalize()
}

/// Whether the directory `dir` is `root` or lies beneath it.
fn within(dir: &Path, root: &Path) -> io::Result<bool> {
    let root = identity(root)?;
    let mut current = Some(dir.canonicalize()?);
    while let Some(path) = current {
        if identity(&path)? == root {
            return Ok(true);
        }
        current = path.parent().map(Path::to_path_buf);
    }
    Ok(false)
}

/// Whether two names in `dir` name the same entry there: equal, or equal
/// under the directory's case or Unicode folding. A probe file with exactly
/// the first name is created in a new private directory inside `dir`, which
/// takes its folding from `dir`, looked up under the second name, and
/// removed with that directory. The names keep their own length, so any
/// two names `dir` can hold can be compared.
fn same_entry(dir: &Path, first: &std::ffi::OsStr, second: &std::ffi::OsStr) -> io::Result<bool> {
    if first == second {
        return Ok(true);
    }
    let probes = dir.join(format!(".cognigraph-name-probe-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&probes)?;
    let aliased = (|| {
        let probe = probes.join(first);
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)?;
        match fs::symlink_metadata(probes.join(second)) {
            Ok(_) => Ok(identity(&probe)? == identity(&probes.join(second))?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    })();
    let _ = fs::remove_dir_all(&probes);
    aliased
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

#[cfg(test)]
thread_local! {
    pub(super) static FAIL_DIRECTORY_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(test)]
    if FAIL_DIRECTORY_SYNC.replace(false) {
        return Err(io::Error::other("injected directory sync failure"));
    }
    File::open(dir)?.sync_all()
}

/// An I/O error is returned only while the final name is still unpublished.
/// Once linked, the file belongs to the operator even if directory sync fails.
pub(crate) enum Publication {
    Durable,
    Unconfirmed(io::Error),
}

pub(crate) const EXIT_DURABILITY_UNCONFIRMED: i32 = 6;

pub(crate) fn sync_warning(output: &Path, error: &io::Error) -> String {
    format!(
        "published {} with durability unconfirmed: directory sync failed: {error}. \
         Verify the existing store before retrying with a new output path.",
        output.display()
    )
}

/// Make the closed staging store durable and give it the final name. A hard
/// link fails if `output` exists, so a store that appeared meanwhile is never
/// replaced.
pub(crate) fn publish(store: &Path, output: &Path) -> io::Result<Publication> {
    release_mode(store)?;
    link_new(store, output)
}

/// Make the closed staging store durable and link it at `output`, which
/// must not exist, keeping the store's mode.
pub(crate) fn link_new(store: &Path, output: &Path) -> io::Result<Publication> {
    File::open(store)?.sync_all()?;
    fs::hard_link(store, output)?;
    Ok(match sync_dir(&parent(output)) {
        Ok(()) => Publication::Durable,
        Err(error) => Publication::Unconfirmed(error),
    })
}

/// Write the report under a temporary name in its directory, then rename.
/// The temporary name has a fixed length, so a report may have any name its
/// directory can hold.
pub(crate) fn write_report(path: &Path, body: &[u8]) -> io::Result<()> {
    let temporary = path.with_file_name(format!(".cognigraph-report-{}.tmp", uuid::Uuid::new_v4()));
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
