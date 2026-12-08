//! Custody staging: a stage left by an interrupted run of the same scope is
//! removed by the next run, a stage another run holds and other scopes'
//! stages are left alone, a cleanup failure is part of the returned error,
//! backup and restore hash each blob at most twice, and the bounded read
//! stops one byte past the length it checked.

use tempfile::TempDir;

use super::tests::{INCARNATION, TENANT, blob_path, cas_root, plan, stage_blob};
use super::*;

const LIMIT: u64 = 1024;

/// A directory shaped like a stage an interrupted run left behind.
fn stale_stage(parent: &Path, prefix: &str) -> PathBuf {
    let path = parent.join(format!("{prefix}-{}.partial", Uuid::new_v4()));
    let shard = path.join(SHA256_DIRECTORY).join("ab");
    fs::create_dir_all(&shard).unwrap();
    fs::write(shard.join("leftover"), b"half a blob").unwrap();
    path
}

fn restore_prefix(tenant: &str) -> String {
    format!(
        ".cognigraph-restore-{}",
        tenant_scope_hex(tenant, INCARNATION).unwrap()
    )
}

struct Bundled {
    _source: TempDir,
    _parent: TempDir,
    bundle: PathBuf,
    plan: ArtifactRecoveryPlanV1,
    blobs: Vec<ArtifactRecoveryBlob>,
}

fn bundled(contents: &[&[u8]]) -> Bundled {
    let source = cas_root();
    let blobs: Vec<_> = contents
        .iter()
        .map(|bytes| stage_blob(source.path(), TENANT, INCARNATION, bytes))
        .collect();
    let plan = plan(blobs.clone());
    let cas = LocalArtifactCas::open(source.path(), LIMIT).unwrap();
    let parent = tempfile::tempdir().unwrap();
    let bundle = parent.path().join("bundle");
    create_bundle(&cas, &plan, &bundle, LIMIT).unwrap();
    Bundled {
        _source: source,
        _parent: parent,
        bundle,
        plan,
        blobs,
    }
}

fn restore(bundled: &Bundled, target: &Path) -> Result<ArtifactRestoreReceiptV1, CogniGraphError> {
    restore_bundle(
        &bundled.bundle,
        target,
        &bundled.plan.plan_digest,
        TENANT,
        INCARNATION,
        LIMIT,
    )
}

#[test]
fn a_restore_removes_a_stale_stage_of_its_scope_and_keeps_others() {
    let bundled = bundled(&[b"stale stage"]);
    let target = cas_root();
    let tenants = target.path().join("tenants");
    let ours = stale_stage(&tenants, &restore_prefix(TENANT));
    let theirs = stale_stage(&tenants, &restore_prefix("tenant-b"));
    restore(&bundled, target.path()).unwrap();
    assert!(!ours.exists(), "the stale stage of this scope is removed");
    assert!(theirs.exists(), "another scope's stage is not this run's");
}

#[cfg(unix)]
#[test]
fn a_stage_another_run_holds_is_left_alone() {
    let bundled = bundled(&[b"live stage"]);
    let target = cas_root();
    let live = stale_stage(&target.path().join("tenants"), &restore_prefix(TENANT));
    let held = File::open(&live).unwrap();
    rustix::fs::flock(&held, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
    restore(&bundled, target.path()).unwrap();
    assert!(live.exists(), "a held stage belongs to a running restore");
}

#[test]
fn a_backup_removes_a_stale_stage_for_its_destination_only() {
    let source = cas_root();
    let blob = stage_blob(source.path(), TENANT, INCARNATION, b"backup stage");
    let plan = plan(vec![blob]);
    let cas = LocalArtifactCas::open(source.path(), LIMIT).unwrap();
    let parent = tempfile::tempdir().unwrap();
    let bundle = parent.path().join("bundle");
    let ours = stale_stage(parent.path(), &backup_stage_prefix(&bundle).unwrap());
    let other = stale_stage(
        parent.path(),
        &backup_stage_prefix(&parent.path().join("other-bundle")).unwrap(),
    );
    create_bundle(&cas, &plan, &bundle, LIMIT).unwrap();
    assert!(!ours.exists(), "the stale stage for this bundle is removed");
    assert!(other.exists(), "another bundle's stage is left alone");
}

#[test]
fn a_cleanup_failure_is_part_of_the_error() {
    let bundled = bundled(&[b"cleanup"]);
    // Same length, other bytes: refused while the stage is being filled.
    fs::write(blob_path(&bundled.bundle, &bundled.blobs[0]), b"CLEANUP").unwrap();
    let target = cas_root();
    test_hooks::fail_cleanup(true);
    let error = restore(&bundled, target.path()).expect_err("tampered blob");
    test_hooks::fail_cleanup(false);
    let message = error.to_string();
    assert!(message.contains("could not be removed"), "{message}");
    assert!(message.contains(".cognigraph-restore-"), "{message}");
}

#[test]
fn backup_and_restore_hash_each_blob_at_most_twice() {
    test_hooks::take_hash_passes();
    let bundled = bundled(&[b"one", b"two", b"three"]);
    let backup = test_hooks::take_hash_passes();
    assert!(backup <= 6, "backup hashed {backup} times for 3 blobs");
    let target = cas_root();
    restore(&bundled, target.path()).unwrap();
    let restored = test_hooks::take_hash_passes();
    assert!(restored <= 6, "restore hashed {restored} times for 3 blobs");
}

#[test]
fn a_tampered_blob_is_still_refused_before_publication() {
    let bundled = bundled(&[b"guarded"]);
    fs::write(blob_path(&bundled.bundle, &bundled.blobs[0]), b"GUARDED").unwrap();
    let target = cas_root();
    assert!(restore(&bundled, target.path()).is_err());
    let scope = target
        .path()
        .join("tenants")
        .join(tenant_scope_hex(TENANT, INCARNATION).unwrap());
    assert!(!scope.exists());
}

/// Counts the bytes a reader hands out.
struct Counting<R> {
    inner: R,
    read: u64,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.read += read as u64;
        Ok(read)
    }
}

#[test]
fn the_bounded_read_stops_one_byte_past_the_checked_length() {
    let mut growing = Counting {
        inner: std::io::repeat(7).take(1 << 20),
        read: 0,
    };
    let error = read_exact_length(&mut growing, 10, "growing file").expect_err("it grew");
    assert!(error.to_string().contains("length changed"), "{error}");
    assert!(growing.read <= 11, "read {} bytes", growing.read);
    let exact = read_exact_length(&b"0123456789"[..], 10, "exact file").unwrap();
    assert_eq!(exact, b"0123456789");
}
