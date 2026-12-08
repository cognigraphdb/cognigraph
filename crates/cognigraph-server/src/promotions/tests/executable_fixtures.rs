//! The executable the fixtures pin: the running test binary, or another
//! binary named for an export that a real server will consume.

use std::cell::RefCell;

use super::*;

thread_local! {
    static PINNED: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Pin `path` instead of the running test binary for fixtures built on this
/// thread.
pub(super) fn pin_executable(path: PathBuf) {
    PINNED.with(|slot| *slot.borrow_mut() = Some(path));
}

pub(super) fn pinned_executable_path() -> PathBuf {
    PINNED
        .with(|slot| slot.borrow().clone())
        .unwrap_or_else(|| std::env::current_exe().unwrap())
}

/// The digest of the pinned executable.
pub(super) async fn current_executable_digest() -> Result<String, CogniGraphError> {
    match PINNED.with(|slot| slot.borrow().clone()) {
        Some(path) => Ok(digest_bytes(&fs::read(path).unwrap())),
        None => crate::artifact_consumption::current_executable_digest().await,
    }
}
