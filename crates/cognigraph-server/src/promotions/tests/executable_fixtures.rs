//! The executable the fixtures pin: the running test binary, or another
//! binary named for an export that a real server will consume.
//!
//! Each is read from one open file, taken the first time a fixture needs it,
//! so its digest and every copy staged in an artifact store come from the
//! same bytes. A linker that relinks the test binary while the tests run
//! writes a new file in its place; the open file keeps the old one, so a
//! test cannot see two versions of its own executable.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::io::Write as _;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, OnceLock};

use super::*;

const READ_BYTES: usize = 1 << 20;

/// One read of an executable: the open file, its digest and its length.
pub(super) struct ExecutableSnapshot {
    file: fs::File,
    digest: String,
    length: u64,
}

impl ExecutableSnapshot {
    pub(super) fn open(path: &Path) -> Self {
        let file = fs::File::open(path)
            .unwrap_or_else(|error| panic!("cannot open executable {}: {error}", path.display()));
        let mut hasher = Sha256::new();
        let mut length = 0_u64;
        let mut buffer = vec![0_u8; READ_BYTES];
        loop {
            let read = file.read_at(&mut buffer, length).unwrap();
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            length += read as u64;
        }
        let digest = digest_hex(&hasher.finalize());
        Self {
            file,
            digest,
            length,
        }
    }

    pub(super) fn digest(&self) -> &str {
        &self.digest
    }

    pub(super) fn length(&self) -> u64 {
        self.length
    }

    /// Write the bytes the digest was taken from to `destination`.
    pub(super) fn copy_to(&self, destination: &Path) {
        let mut output = fs::File::create(destination).unwrap();
        let mut buffer = vec![0_u8; READ_BYTES];
        let mut offset = 0_u64;
        while offset < self.length {
            let want = READ_BYTES.min((self.length - offset) as usize);
            let read = self.file.read_at(&mut buffer[..want], offset).unwrap();
            assert!(read > 0, "the executable ended before its recorded length");
            output.write_all(&buffer[..read]).unwrap();
            offset += read as u64;
        }
        output.sync_all().unwrap();
    }
}

static RUNNING: OnceLock<Arc<ExecutableSnapshot>> = OnceLock::new();

thread_local! {
    static PINNED: RefCell<Option<Arc<ExecutableSnapshot>>> = const { RefCell::new(None) };
}

/// Pin `path` instead of the running test binary for fixtures built on this
/// thread. The file is read now.
pub(super) fn pin_executable(path: PathBuf) {
    let snapshot = Arc::new(ExecutableSnapshot::open(&path));
    PINNED.with(|slot| *slot.borrow_mut() = Some(snapshot));
}

/// The executable fixtures on this thread pin.
pub(super) fn pinned_executable() -> Arc<ExecutableSnapshot> {
    PINNED
        .with(|slot| slot.borrow().clone())
        .unwrap_or_else(|| {
            RUNNING
                .get_or_init(|| {
                    Arc::new(ExecutableSnapshot::open(&std::env::current_exe().unwrap()))
                })
                .clone()
        })
}

/// The digest of the pinned executable.
pub(super) async fn current_executable_digest() -> Result<String, CogniGraphError> {
    Ok(pinned_executable().digest().to_string())
}

fn digest_hex(digest: &[u8]) -> String {
    let mut hex = String::from("sha256:");
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}
