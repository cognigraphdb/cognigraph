//! Verified additive restore into an existing tenant scope.
//!
//! The scope may hold blobs of other evidence records; they are left alone and
//! the scope's tree is not required to equal the plan. The plan's blobs the
//! scope already holds are reread and hashed through the CAS before anything
//! is written. The missing blobs are staged under `tenants/`, hashed while
//! they are copied, and published one file at a time with a no-replace rename.
//! A destination that appears meanwhile is kept and verified like any present
//! blob. No existing file is ever replaced or removed.

use super::*;

pub(super) fn restore_into_existing_scope(
    restore: &ScopeRestore<'_>,
) -> Result<ArtifactRestoreReceiptV2, CogniGraphError> {
    let tenants = restore.cas.tenants_root();
    let scope = checked_named_directory(
        tenants,
        &restore.scope_hex,
        "existing artifact tenant scope",
    )?;
    let algorithm = checked_named_directory(
        &scope,
        SHA256_DIRECTORY,
        "existing artifact SHA-256 directory",
    )?;
    let (present, missing) = partition(&algorithm, &restore.plan.blobs)?;
    // Hash pass one for present blobs, before anything is written.
    for blob in &present {
        verify_present(restore, blob)?;
    }

    let owned = create_stage(tenants, &restore.stage_prefix)?;
    let result = (|| {
        let stage_algorithm = owned.path.join(SHA256_DIRECTORY);
        create_private_directory(&stage_algorithm)?;
        // Hash pass one for missing blobs: each is hashed while it is copied.
        copy_plan_from_bundle(&restore.bundle_algorithm, &missing, &stage_algorithm)?;

        let mut added = Vec::new();
        let mut appeared = Vec::new();
        let published = publish_missing(
            &stage_algorithm,
            &algorithm,
            &missing,
            &mut added,
            &mut appeared,
        );
        published.map_err(|error| after_additions(error, &scope, added.len()))?;

        // Hash pass two: every plan blob is reread through a fresh CAS.
        let final_cas = LocalArtifactCas::open(restore.cas.root(), restore.max_total_bytes)?;
        verify_plan_in_cas(&final_cas, restore.plan).map_err(|error| {
            if added.is_empty() {
                error
            } else {
                published_but_unverified("restored artifact tenant scope", &scope, error)
            }
        })?;

        let present = present
            .iter()
            .map(|blob| blob.blob_digest.clone())
            .chain(appeared)
            .collect();
        ArtifactRestoreReceiptV2::new(restore.plan, restore.backup, added, present)
    })();
    // Nothing of the stage is ever published as a whole: always remove it.
    finish_stage(result, &owned, false)
}

/// Split the plan's blobs by whether their destination exists. Anything at a
/// blob path other than a regular non-symlink file is refused.
fn partition(
    algorithm: &Path,
    blobs: &[ArtifactRecoveryBlob],
) -> Result<(Vec<ArtifactRecoveryBlob>, Vec<ArtifactRecoveryBlob>), CogniGraphError> {
    let mut present = Vec::new();
    let mut missing = Vec::new();
    for blob in blobs {
        let hex = parse_sha256_digest(&blob.blob_digest)?;
        let shard = algorithm.join(&hex[..2]);
        match fs::symlink_metadata(&shard) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Ok(_) => {
                return Err(storage_conflict(format!(
                    "the SHA-256 shard of blob {} in the existing tenant scope is not a normal non-symlink directory; nothing was restored",
                    blob.blob_digest
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing.push(blob.clone());
                continue;
            }
            Err(error) => {
                return Err(storage_error(
                    "cannot inspect an existing artifact SHA-256 shard",
                    error,
                ));
            }
        }
        match fs::symlink_metadata(shard.join(&hex[2..])) {
            Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {
                present.push(blob.clone());
            }
            Ok(_) => {
                return Err(storage_conflict(format!(
                    "the path of blob {} in the existing tenant scope is not a regular non-symlink file; nothing was restored",
                    blob.blob_digest
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing.push(blob.clone());
            }
            Err(error) => {
                return Err(storage_error(
                    "cannot inspect an existing artifact blob",
                    error,
                ));
            }
        }
    }
    Ok((present, missing))
}

/// Reread and hash one blob the scope already holds, through the CAS's checked
/// open.
fn verify_present(
    restore: &ScopeRestore<'_>,
    blob: &ArtifactRecoveryBlob,
) -> Result<(), CogniGraphError> {
    restore
        .cas
        .open_checked_blob(
            &restore.plan.tenant,
            &restore.plan.tenant_incarnation,
            &blob.blob_digest,
            blob.byte_length,
        )
        .and_then(|mut file| hash_reader(&mut file, &blob.blob_digest, blob.byte_length))
        .map_err(|error| {
            storage_conflict(format!(
                "the existing blob {} in the destination tenant scope does not match the recovery plan ({error}); the existing file was not changed and nothing was restored",
                blob.blob_digest
            ))
        })
}

/// Publish each staged blob into its destination shard without replacement.
/// A destination that exists by then is recorded in `appeared` and left as it
/// is; the final reread verifies it.
fn publish_missing(
    stage_algorithm: &Path,
    algorithm: &Path,
    missing: &[ArtifactRecoveryBlob],
    added: &mut Vec<String>,
    appeared: &mut Vec<String>,
) -> Result<(), CogniGraphError> {
    let mut touched = BTreeSet::new();
    for blob in missing {
        let hex = parse_sha256_digest(&blob.blob_digest)?;
        let shard = ensure_destination_shard(algorithm, &hex[..2])?;
        #[cfg(test)]
        test_hooks::run_before_blob_publication(&shard.join(&hex[2..]));
        if publish_file_no_replace(&stage_algorithm.join(&hex[..2]), &shard, &hex[2..])? {
            added.push(blob.blob_digest.clone());
            touched.insert(shard);
        } else {
            appeared.push(blob.blob_digest.clone());
        }
    }
    if added.is_empty() {
        return Ok(());
    }
    for shard in &touched {
        sync_directory_after_publication(shard, "restored artifact blob")?;
    }
    sync_directory_after_publication(algorithm, "restored artifact SHA-256 shard")
}

/// The destination shard: created privately when absent, accepted when it is
/// already a normal directory.
fn ensure_destination_shard(algorithm: &Path, shard: &str) -> Result<PathBuf, CogniGraphError> {
    match private_directory_builder().create(algorithm.join(shard)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(storage_error(
                "cannot create a restored artifact SHA-256 shard",
                error,
            ));
        }
    }
    checked_named_directory(algorithm, shard, "restored artifact SHA-256 shard")
}

/// A failure after some blobs were published says so: each of them was
/// hashed while it was staged, and a later restore of the same bundle
/// verifies them and adds the rest.
fn after_additions(error: CogniGraphError, scope: &Path, added: usize) -> CogniGraphError {
    if added == 0 {
        return error;
    }
    CogniGraphError::BackendError(format!(
        "{error}; {added} blob(s) hashed while staged were already added to {}; a later restore of the same bundle rereads them and adds the rest",
        scope.display()
    ))
}
