//! The executable the promotion fixtures pin is read once: a file replaced
//! on disk after it was pinned, as a relink replaces a test binary, does not
//! change the digest the fixtures report or the bytes they stage.

use super::*;

#[tokio::test]
async fn a_pinned_executable_replaced_on_disk_keeps_the_bytes_it_was_pinned_with() {
    let binaries = tempfile::tempdir().unwrap();
    let path = binaries.path().join("cognigraph-server");
    fs::write(&path, b"first build\n").unwrap();
    pin_executable(path.clone());
    let pinned = current_executable_digest().await.unwrap();
    assert_eq!(pinned, digest_bytes(b"first build\n"));

    // A linker writes the new build beside the old one and renames it over.
    let next = binaries.path().join("cognigraph-server.next");
    fs::write(&next, b"second build, a little longer\n").unwrap();
    fs::rename(&next, &path).unwrap();

    assert_eq!(current_executable_digest().await.unwrap(), pinned);
    let cas_root = tempfile::tempdir().unwrap();
    let length = stage_current_executable(cas_root.path(), &pinned);
    assert_eq!(length, b"first build\n".len() as u64);
    assert_eq!(
        fs::read(staged_blob_path(cas_root.path(), &pinned)).unwrap(),
        b"first build\n"
    );
}

/// The running test binary is read once too, so this holds even while the
/// file is replaced; the staged copy carries the digest, in the server's
/// `sha256:` form, of exactly the bytes staged.
#[tokio::test]
async fn the_running_test_binary_is_staged_with_the_digest_of_its_bytes() {
    let first = current_executable_digest().await.unwrap();
    assert_eq!(current_executable_digest().await.unwrap(), first);
    let cas_root = tempfile::tempdir().unwrap();
    let length = stage_current_executable(cas_root.path(), &first);
    let staged = fs::read(staged_blob_path(cas_root.path(), &first)).unwrap();
    assert_eq!(staged.len() as u64, length);
    assert_eq!(digest_bytes(&staged), first);
}
