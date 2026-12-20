//! Archive validation.

use super::*;

pub(crate) fn validate_archive_record(job: &JobHeader) -> Result<(), CogniGraphError> {
    if !matches!(
        job.schema_version,
        JOB_SCHEMA_VERSION
            | M21_JOB_SCHEMA_VERSION
            | M22_JOB_SCHEMA_VERSION
            | M23_JOB_SCHEMA_VERSION
    ) {
        return Err(CogniGraphError::DocumentConflict(format!(
            "archive job `{}` has unsupported schema version {}",
            job.id, job.schema_version
        )));
    }
    let Some(archived_at) = job.archived_at_ms else {
        return Err(CogniGraphError::DocumentConflict(format!(
            "archive job `{}` is unmarked",
            job.id
        )));
    };
    if !job.status.terminal() {
        return Err(CogniGraphError::DocumentConflict(format!(
            "archive job `{}` is nonterminal",
            job.id
        )));
    }
    let valid_event = job.events.last().is_some_and(|event| {
        event.event == "archived"
            && event.sequence == job.events.len().saturating_sub(1) as u64
            && event.at >= archived_at
            && event.from_status == Some(job.status)
            && event.to_status == Some(job.status)
    });
    if !valid_event {
        return Err(CogniGraphError::DocumentConflict(format!(
            "archive job `{}` has no valid terminal archive event",
            job.id
        )));
    }
    Ok(())
}
/// Compare the actual frozen JSON, including fields a typed payload may ignore.
pub(crate) fn same_frozen_body(left: &Value, right: &Value) -> bool {
    left.get("input").is_some()
        && left.get("_execution").is_some()
        && left.get("input") == right.get("input")
        && left.get("_execution") == right.get("_execution")
}

/// Whether `input` is what the job of this stored header document was
/// submitted with.
pub(crate) fn input_matches_header(header: &Value, input: &Value) -> Result<bool, CogniGraphError> {
    let digest = digest_json(&json!({ "kind": header.get("kind"), "input": input }))?;
    Ok(header
        .get("input_digest")
        .and_then(Value::as_str)
        .is_some_and(|stored| same_input_digest(stored, &digest)))
}

impl JobManager {
    /// Read bodies only for an actual duplicate. The two headers may share
    /// a body or either one may still carry the original inline fields.
    pub(super) async fn duplicate_bodies_match(
        &self,
        tenant: &str,
        id: &str,
    ) -> Result<bool, CogniGraphError> {
        let detached = self
            .stored_document(tenant, JOB_BODIES_COLLECTION, id)
            .await?;
        let split = detached.is_some();
        let mut authority = detached;
        for collection in [JOBS_COLLECTION, JOB_ARCHIVE_COLLECTION] {
            let Some(doc) = self.stored_document(tenant, collection, id).await? else {
                return Ok(false);
            };
            if inline_body(&doc) {
                if authority
                    .as_ref()
                    .is_some_and(|body| !same_frozen_body(body, &doc))
                {
                    return Ok(false);
                }
                authority = Some(doc);
            } else if !split {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

pub(super) fn normalized_archive_lineage(job: &JobHeader) -> Result<Value, CogniGraphError> {
    let mut normalized = job.clone();
    normalized.archived_at_ms = None;
    normalized.updated_at_ms = 0;
    if normalized
        .events
        .last()
        .is_some_and(|event| event.event == "archived")
    {
        normalized.events.pop();
    }
    serde_json::to_value(normalized).map_err(CogniGraphError::from)
}
pub(super) fn same_archived_lineage(
    left: &JobHeader,
    right: &JobHeader,
) -> Result<bool, CogniGraphError> {
    validate_archive_record(left)?;
    validate_archive_record(right)?;
    Ok(normalized_archive_lineage(left)? == normalized_archive_lineage(right)?)
}
pub(crate) fn archive_matches_hot(
    hot: &JobHeader,
    archive: &JobHeader,
) -> Result<bool, CogniGraphError> {
    validate_archive_record(archive)?;
    if !hot.status.terminal() || hot.archived_at_ms.is_some() {
        return Ok(false);
    }
    Ok(normalized_archive_lineage(hot)? == normalized_archive_lineage(archive)?)
}
