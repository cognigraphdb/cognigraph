//! Additive restore into an existing tenant scope: the bundle of another
//! evidence record of the same tenant incarnation adds only the blobs the
//! scope lacks, a blob the scope already holds is reread and hashed but never
//! replaced, anything other than a regular file at a blob path is refused, a
//! mismatching present blob stops the restore before anything is written, and
//! the receipt lists which blobs were added and which were already present.

use tempfile::TempDir;

use super::tests::{INCARNATION, TENANT, attestations, cas_root, digest, stage_blob};
use super::*;

const LIMIT: u64 = 1024;

const CORPUS: &[u8] = b"shared corpus";
const ORACLE: &[u8] = b"shared oracle";
const FIRST: &[u8] = b"first graph";
const FIRST_EXTRA: &[u8] = b"first graph extra";
const SECOND: &[u8] = b"second graph";
const SECOND_EXTRA: &[u8] = b"second graph extra";
const OTHER_EVIDENCE: &[u8] = b"a blob of another evidence record";

/// One source CAS shared by the evidence records of a tenant incarnation,
/// and the bundles made from it.
struct Custody {
    source: TempDir,
    bundles: TempDir,
}

struct Bundle {
    path: PathBuf,
    plan: ArtifactRecoveryPlanV1,
    backup: ArtifactBackupReceiptV1,
}

impl Custody {
    fn new() -> Self {
        Self {
            source: cas_root(),
            bundles: tempfile::tempdir().unwrap(),
        }
    }

    /// Bundle the plan of the evidence record `evidence`, selecting `contents`.
    fn bundle(&self, evidence: &str, contents: &[&[u8]]) -> Bundle {
        let blobs = contents
            .iter()
            .map(|bytes| stage_blob(self.source.path(), TENANT, INCARNATION, bytes))
            .collect();
        let plan = ArtifactRecoveryPlanV1::new(
            TENANT,
            INCARNATION,
            digest(format!("evidence-id:{evidence}")).trim_start_matches("sha256:"),
            digest(format!("evidence:{evidence}")),
            6,
            digest("authority"),
            digest(format!("candidate-set:{evidence}")),
            digest("baseline-set"),
            attestations(),
            blobs,
            5,
        )
        .unwrap();
        let cas = LocalArtifactCas::open(self.source.path(), LIMIT).unwrap();
        let path = self.bundles.path().join(evidence);
        let backup = create_bundle(&cas, &plan, &path, LIMIT).unwrap();
        Bundle { path, plan, backup }
    }
}

fn restore(bundle: &Bundle, target: &Path) -> Result<ArtifactRestoreReceiptV2, CogniGraphError> {
    restore_bundle(
        &bundle.path,
        target,
        &bundle.plan.plan_digest,
        TENANT,
        INCARNATION,
        LIMIT,
    )
}

fn scope(target: &Path) -> PathBuf {
    target
        .join("tenants")
        .join(tenant_scope_hex(TENANT, INCARNATION).unwrap())
}

/// Where the restored copy of `bytes` lives in the target CAS.
fn restored_path(target: &Path, bytes: &[u8]) -> PathBuf {
    let blob_digest = digest(bytes);
    let hex = parse_sha256_digest(&blob_digest).unwrap();
    scope(target)
        .join(SHA256_DIRECTORY)
        .join(&hex[..2])
        .join(&hex[2..])
}

fn sorted_digests(contents: &[&[u8]]) -> Vec<String> {
    let mut digests: Vec<_> = contents.iter().map(digest).collect();
    digests.sort();
    digests
}

/// Every blob of `plan` reads back through a freshly opened CAS.
fn reads_back(target: &Path, plan: &ArtifactRecoveryPlanV1) {
    let cas = LocalArtifactCas::open(target, LIMIT).unwrap();
    verify_plan_in_cas(&cas, plan).unwrap();
}

/// Restore stages left in the target's `tenants` directory.
fn stages(target: &Path) -> Vec<OsString> {
    fs::read_dir(target.join("tenants"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().starts_with(".cognigraph-restore-"))
        .collect()
}

#[cfg(unix)]
fn inode(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt as _;
    fs::symlink_metadata(path).unwrap().ino()
}

#[test]
fn a_second_evidence_record_adds_only_the_blobs_the_scope_lacks() {
    let custody = Custody::new();
    let first = custody.bundle("first", &[CORPUS, ORACLE, FIRST]);
    let second = custody.bundle("second", &[CORPUS, ORACLE, SECOND]);
    let target = cas_root();

    let receipt = restore(&first, target.path()).unwrap();
    assert_eq!(
        receipt.added_blob_digests,
        sorted_digests(&[CORPUS, ORACLE, FIRST])
    );
    assert!(receipt.present_blob_digests.is_empty());
    receipt
        .validate_against(&first.plan, &first.backup)
        .unwrap();

    let receipt = restore(&second, target.path()).unwrap();
    assert_eq!(receipt.added_blob_digests, vec![digest(SECOND)]);
    assert_eq!(
        receipt.present_blob_digests,
        sorted_digests(&[CORPUS, ORACLE])
    );
    receipt
        .validate_against(&second.plan, &second.backup)
        .unwrap();

    reads_back(target.path(), &first.plan);
    reads_back(target.path(), &second.plan);
    assert!(stages(target.path()).is_empty(), "the stage is removed");
}

#[test]
fn restoring_the_same_bundle_twice_adds_nothing_the_second_time() {
    let custody = Custody::new();
    let first = custody.bundle("first", &[CORPUS, FIRST]);
    let target = cas_root();
    let fresh = restore(&first, target.path()).unwrap();
    let again = restore(&first, target.path()).unwrap();
    assert!(again.added_blob_digests.is_empty());
    assert_eq!(again.present_blob_digests, sorted_digests(&[CORPUS, FIRST]));
    again.validate_against(&first.plan, &first.backup).unwrap();
    assert_ne!(again.receipt_digest, fresh.receipt_digest);
    reads_back(target.path(), &first.plan);
    assert!(stages(target.path()).is_empty(), "the stage is removed");
}

#[test]
fn a_blob_of_another_evidence_record_is_left_untouched() {
    let custody = Custody::new();
    let first = custody.bundle("first", &[CORPUS, FIRST]);
    let target = cas_root();
    stage_blob(target.path(), TENANT, INCARNATION, OTHER_EVIDENCE);
    let foreign = restored_path(target.path(), OTHER_EVIDENCE);
    #[cfg(unix)]
    let foreign_inode = inode(&foreign);

    let receipt = restore(&first, target.path()).unwrap();
    assert_eq!(receipt.added_blob_digests, sorted_digests(&[CORPUS, FIRST]));
    assert!(receipt.present_blob_digests.is_empty());
    assert_eq!(fs::read(&foreign).unwrap(), OTHER_EVIDENCE);
    #[cfg(unix)]
    assert_eq!(
        inode(&foreign),
        foreign_inode,
        "the foreign blob is the same file"
    );
    reads_back(target.path(), &first.plan);
}

#[test]
fn a_mismatching_present_blob_stops_the_restore_before_anything_is_written() {
    let custody = Custody::new();
    let first = custody.bundle("first", &[CORPUS, FIRST]);
    let second = custody.bundle("second", &[CORPUS, SECOND]);
    let target = cas_root();
    restore(&first, target.path()).unwrap();
    // Same length, other bytes.
    let tampered = restored_path(target.path(), CORPUS);
    fs::write(&tampered, b"SHARED CORPUS").unwrap();

    let error = restore(&second, target.path()).expect_err("mismatching present blob");
    let message = error.to_string();
    assert!(message.contains(&digest(CORPUS)), "{message}");
    assert!(
        message.contains("the existing file was not changed"),
        "{message}"
    );
    assert_eq!(fs::read(&tampered).unwrap(), b"SHARED CORPUS");
    assert!(
        !restored_path(target.path(), SECOND).exists(),
        "nothing is added"
    );
    assert!(stages(target.path()).is_empty(), "no stage is left");
}

#[test]
fn a_present_blob_of_another_length_is_refused_and_kept() {
    let custody = Custody::new();
    let first = custody.bundle("first", &[CORPUS, FIRST]);
    let second = custody.bundle("second", &[CORPUS, SECOND]);
    let target = cas_root();
    restore(&first, target.path()).unwrap();
    let truncated = restored_path(target.path(), CORPUS);
    fs::write(&truncated, b"shared").unwrap();

    let error = restore(&second, target.path()).expect_err("short present blob");
    assert!(error.to_string().contains(&digest(CORPUS)), "{error}");
    assert_eq!(fs::read(&truncated).unwrap(), b"shared");
    assert!(!restored_path(target.path(), SECOND).exists());
}

#[test]
fn a_directory_at_a_blob_path_is_refused() {
    let custody = Custody::new();
    let first = custody.bundle("first", &[CORPUS, FIRST]);
    let second = custody.bundle("second", &[CORPUS, SECOND]);
    let target = cas_root();
    restore(&first, target.path()).unwrap();
    let occupied = restored_path(target.path(), SECOND);
    fs::create_dir_all(&occupied).unwrap();

    let error = restore(&second, target.path()).expect_err("directory at a blob path");
    assert!(
        error.to_string().contains("regular non-symlink file"),
        "{error}"
    );
    assert!(occupied.is_dir(), "the directory is left in place");
    assert!(stages(target.path()).is_empty());
}

#[cfg(unix)]
#[test]
fn a_symlink_at_a_blob_path_is_refused() {
    let custody = Custody::new();
    let first = custody.bundle("first", &[CORPUS, FIRST]);
    let second = custody.bundle("second", &[CORPUS, SECOND]);
    let target = cas_root();
    restore(&first, target.path()).unwrap();
    // The link even points at the right bytes; it is still not a blob.
    let outside = tempfile::tempdir().unwrap();
    let external = outside.path().join("second");
    fs::write(&external, SECOND).unwrap();
    let linked = restored_path(target.path(), SECOND);
    fs::create_dir_all(linked.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&external, &linked).unwrap();

    let error = restore(&second, target.path()).expect_err("symlink at a blob path");
    assert!(
        error.to_string().contains("regular non-symlink file"),
        "{error}"
    );
    assert!(fs::symlink_metadata(&linked).unwrap().is_symlink());
    assert!(stages(target.path()).is_empty());
}

#[cfg(unix)]
#[test]
fn a_symlinked_shard_or_sha256_directory_is_refused() {
    let custody = Custody::new();
    let first = custody.bundle("first", &[CORPUS, FIRST]);
    let second = custody.bundle("second", &[CORPUS, SECOND]);

    let target = cas_root();
    restore(&first, target.path()).unwrap();
    let shard = restored_path(target.path(), SECOND)
        .parent()
        .unwrap()
        .to_path_buf();
    assert!(!shard.exists(), "the fixture needs a shard of its own");
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), &shard).unwrap();
    assert!(restore(&second, target.path()).is_err());
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);

    let target = cas_root();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir(scope(target.path())).unwrap();
    std::os::unix::fs::symlink(outside.path(), scope(target.path()).join(SHA256_DIRECTORY))
        .unwrap();
    assert!(restore(&first, target.path()).is_err());
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_destination_that_appears_before_publication_is_kept_and_listed_present() {
    use std::cell::Cell;
    use std::rc::Rc;

    let custody = Custody::new();
    let first = custody.bundle("first", &[CORPUS, FIRST]);
    let second = custody.bundle("second", &[CORPUS, SECOND, SECOND_EXTRA]);
    let target = cas_root();
    restore(&first, target.path()).unwrap();
    let raced = restored_path(target.path(), SECOND);
    let raced_name = raced.file_name().unwrap().to_os_string();
    let raced_inode = Rc::new(Cell::new(0));
    let recorded = raced_inode.clone();
    test_hooks::before_blob_publication(Some(Box::new(move |destination: &Path| {
        if destination.file_name() == Some(raced_name.as_os_str()) {
            fs::write(destination, SECOND).unwrap();
            recorded.set(inode(destination));
        }
    })));
    let receipt = restore(&second, target.path());
    test_hooks::before_blob_publication(None);

    let receipt = receipt.unwrap();
    assert_eq!(receipt.added_blob_digests, vec![digest(SECOND_EXTRA)]);
    assert_eq!(
        receipt.present_blob_digests,
        sorted_digests(&[CORPUS, SECOND])
    );
    assert_ne!(raced_inode.get(), 0, "the hook ran");
    assert_eq!(inode(&raced), raced_inode.get(), "the raced file is kept");
    reads_back(target.path(), &second.plan);
    assert!(stages(target.path()).is_empty());
}

#[test]
fn a_racing_destination_with_other_bytes_is_kept_and_fails_the_reread() {
    let custody = Custody::new();
    let first = custody.bundle("first", &[CORPUS, FIRST]);
    let second = custody.bundle("second", &[CORPUS, SECOND, SECOND_EXTRA]);
    let target = cas_root();
    restore(&first, target.path()).unwrap();
    let raced = restored_path(target.path(), SECOND);
    let raced_name = raced.file_name().unwrap().to_os_string();
    test_hooks::before_blob_publication(Some(Box::new(move |destination: &Path| {
        if destination.file_name() == Some(raced_name.as_os_str()) {
            fs::write(destination, b"SECOND GRAPH").unwrap();
        }
    })));
    let result = restore(&second, target.path());
    test_hooks::before_blob_publication(None);

    let message = result.expect_err("raced bytes").to_string();
    assert!(message.contains("final verification failed"), "{message}");
    assert_eq!(fs::read(&raced).unwrap(), b"SECOND GRAPH", "not replaced");
    assert_eq!(
        fs::read(restored_path(target.path(), SECOND_EXTRA)).unwrap(),
        SECOND_EXTRA,
        "the verified missing blob was added"
    );
    assert!(stages(target.path()).is_empty());
}

#[test]
fn an_additive_restore_removes_a_stale_stage_of_its_scope() {
    let custody = Custody::new();
    let first = custody.bundle("first", &[CORPUS, FIRST]);
    let second = custody.bundle("second", &[CORPUS, SECOND]);
    let target = cas_root();
    restore(&first, target.path()).unwrap();
    let prefix = format!(
        ".cognigraph-restore-{}",
        tenant_scope_hex(TENANT, INCARNATION).unwrap()
    );
    let stale = target
        .path()
        .join("tenants")
        .join(format!("{prefix}-{}.partial", Uuid::new_v4()));
    fs::create_dir_all(stale.join(SHA256_DIRECTORY).join("ab")).unwrap();

    restore(&second, target.path()).unwrap();
    assert!(
        stages(target.path()).is_empty(),
        "the stale stage is removed"
    );
}

#[test]
fn an_additive_restore_hashes_each_blob_at_most_twice() {
    let custody = Custody::new();
    let first = custody.bundle("first", &[CORPUS, ORACLE, FIRST]);
    let second = custody.bundle("second", &[CORPUS, ORACLE, SECOND]);
    let target = cas_root();
    restore(&first, target.path()).unwrap();
    test_hooks::take_hash_passes();
    restore(&second, target.path()).unwrap();
    let passes = test_hooks::take_hash_passes();
    assert!(
        passes <= 6,
        "additive restore hashed {passes} times for 3 blobs"
    );
}

/// A receipt with two added blobs and one present blob.
fn mixed_receipt() -> (Bundle, ArtifactRestoreReceiptV2, Custody) {
    let custody = Custody::new();
    let bundle = custody.bundle("mixed", &[CORPUS, FIRST, FIRST_EXTRA]);
    let receipt = ArtifactRestoreReceiptV2::new(
        &bundle.plan,
        &bundle.backup,
        vec![digest(FIRST_EXTRA), digest(FIRST)],
        vec![digest(CORPUS)],
    )
    .unwrap();
    (bundle, receipt, custody)
}

#[test]
fn the_v2_receipt_digest_covers_both_sorted_lists() {
    let (bundle, receipt, _custody) = mixed_receipt();
    assert_eq!(receipt.domain, "cognigraph.artifact-restore-receipt.v2");
    assert_eq!(receipt.domain, ARTIFACT_RESTORE_RECEIPT_V2_DOMAIN);
    assert_eq!(receipt.schema_version, 2);
    assert_eq!(
        receipt.added_blob_digests,
        sorted_digests(&[FIRST, FIRST_EXTRA])
    );
    assert_eq!(receipt.present_blob_digests, vec![digest(CORPUS)]);
    assert_eq!(
        receipt.receipt_digest,
        typed_record_digest(&receipt, "receipt_digest").unwrap()
    );
    let parsed: ArtifactRestoreReceiptV2 =
        serde_json::from_slice(&receipt.canonical_bytes().unwrap()).unwrap();
    assert_eq!(parsed, receipt);

    // Moving a blob between the lists without a new digest is detected.
    let mut moved = receipt.clone();
    let blob = moved.present_blob_digests.pop().unwrap();
    moved.added_blob_digests.push(blob);
    moved.added_blob_digests.sort();
    assert!(
        moved
            .validate_against(&bundle.plan, &bundle.backup)
            .is_err()
    );
    assert_ne!(
        restore_receipt_v2_digest(&moved).unwrap(),
        receipt.receipt_digest
    );
}

#[test]
fn validation_rejects_lists_that_do_not_partition_the_plan() {
    type Edit = fn(&mut ArtifactRestoreReceiptV2);
    let edits: [(&str, Edit); 7] = [
        ("a dropped blob", |receipt| {
            receipt.present_blob_digests.clear();
        }),
        ("a blob in both lists", |receipt| {
            let blob = receipt.present_blob_digests[0].clone();
            receipt.added_blob_digests.push(blob);
            receipt.added_blob_digests.sort();
        }),
        ("a duplicated blob", |receipt| {
            let blob = receipt.added_blob_digests[0].clone();
            receipt.added_blob_digests.insert(0, blob);
        }),
        ("an unsorted list", |receipt| {
            receipt.added_blob_digests.reverse();
        }),
        ("a blob outside the plan", |receipt| {
            receipt.added_blob_digests.push(digest("outside the plan"));
            receipt.added_blob_digests.sort();
        }),
        ("a malformed digest", |receipt| {
            receipt.present_blob_digests[0] = "sha256:not-a-digest".into();
        }),
        ("an emptied receipt", |receipt| {
            receipt.added_blob_digests.clear();
            receipt.present_blob_digests.clear();
        }),
    ];
    let (bundle, receipt, _custody) = mixed_receipt();
    receipt
        .validate_against(&bundle.plan, &bundle.backup)
        .unwrap();
    for (label, edit) in edits {
        let mut edited = receipt.clone();
        edit(&mut edited);
        edited.receipt_digest = restore_receipt_v2_digest(&edited).unwrap();
        assert!(
            edited
                .validate_against(&bundle.plan, &bundle.backup)
                .is_err(),
            "{label} was accepted"
        );
    }
    assert!(
        ArtifactRestoreReceiptV2::new(
            &bundle.plan,
            &bundle.backup,
            vec![digest(FIRST)],
            vec![digest(CORPUS)],
        )
        .is_err(),
        "a receipt that omits a plan blob cannot be built"
    );
}
