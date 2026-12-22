//! Ownership of the stored draft a `construct.draft` job accumulates into.
//!
//! The accumulator is `space_type_drafts/{space_type}`, stamped with the
//! `drafting_job` that wrote it. A pass checks, before spending any
//! completion, that the space was not accepted meanwhile, that a resumed pass
//! continues its own accumulator, and that a first pass does not replace the
//! accumulator of another job that is still running; just before writing it
//! checks that the stored draft did not change while the pass ran. Every
//! refusal fails the job and writes nothing.

use super::*;

/// A draft write precedes its job checkpoint. Only the current boundary
/// and the next batch can belong to this pass. At completion both bounds
/// are the total, including when recovery skips the loop altogether.
pub(super) fn checked_draft(
    stored: Option<&Value>,
    record: &JobRecord,
    end: usize,
) -> Result<(SpaceType, usize), CogniGraphError> {
    let JobPayload::Draft {
        space_type: space,
        documents,
        sample_cap,
        ..
    } = &record.body.payload
    else {
        unreachable!("only a draft worker reads a draft checkpoint")
    };
    let job = &record.id;
    let start = record.progress.completed;
    let total = documents.len();
    let conflict = || {
        CogniGraphError::DocumentConflict(format!(
            "draft accumulator `{SPACE_TYPE_DRAFTS}/{space}` does not match job `{job}` \
             at document {start} of {total}. Restore its matching draft or retry with mode `restart`"
        ))
    };
    let doc = stored.ok_or_else(conflict)?;
    let done = doc["documents_drafted"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(conflict)?;
    let status = doc["status"].as_str();
    let valid_status = if done < total {
        status == Some("drafting")
    } else {
        // Acceptance may land after the last write but before the report.
        status == Some("draft") || (start == total && status == Some("accepted"))
    };
    // Each completed group contributes its deterministic sample. An older
    // worker could repeat a batch after interruption, so only a shortfall
    // proves that the stored draft cannot cover the reported prefix.
    let minimum_samples: usize = documents
        .iter()
        .take(done)
        .map(|group| group.len().min((*sample_cap).max(1)))
        .sum();
    if doc["drafting_job"].as_str() != Some(job.as_str())
        || doc["sampled_chunks"]
            .as_u64()
            .is_none_or(|n| n < minimum_samples as u64)
        || doc["documents_total"] != total
        || (done != start && done != end)
        || !valid_status
        || !doc["entities"].is_array()
        || !doc["relation_rules"].is_array()
    {
        return Err(conflict());
    }
    let draft: SpaceType = serde_json::from_value(doc.clone()).map_err(|_| conflict())?;
    if draft.id != *space {
        return Err(conflict());
    }
    Ok((draft, done))
}

impl JobManager {
    /// The job that is still writing `stored` (a `drafting` accumulator whose
    /// `drafting_job` record exists and is not terminal), if any.
    pub(crate) async fn active_draft_writer(
        &self,
        tenant: &str,
        stored: &Value,
    ) -> Result<Option<String>, CogniGraphError> {
        if stored.get("status").and_then(Value::as_str) != Some("drafting") {
            return Ok(None);
        }
        let Some(writer) = stored.get("drafting_job").and_then(Value::as_str) else {
            return Ok(None);
        };
        Ok(self
            .get_raw_any(tenant, writer)
            .await?
            .filter(|job| !job.status.terminal())
            .map(|job| job.header.id))
    }

    /// The stored draft a pass of job `job_id` starting at document `start`
    /// may continue (`start > 0`) or replace (`start == 0`).
    pub(super) async fn claim_draft_accumulator(
        &self,
        tenant: &str,
        scoped: &TenantScoped,
        space_type: &str,
        job_id: &str,
        start: usize,
    ) -> Result<Option<Value>, CogniGraphError> {
        if scoped
            .get_document(SPACE_TYPES, space_type)
            .await?
            .is_some()
        {
            return Err(CogniGraphError::DocumentConflict(format!(
                "space `{space_type}` already exists in `{SPACE_TYPES}` — it was accepted after \
                 this draft job was submitted; the drafter creates NEW spaces only, so the job \
                 writes nothing"
            )));
        }
        let stored = scoped.get_document(SPACE_TYPE_DRAFTS, space_type).await?;
        let accumulator = format!("draft accumulator `{SPACE_TYPE_DRAFTS}/{space_type}`");
        if let Some(doc) = &stored
            && doc.get("status").and_then(Value::as_str) == Some("accepted")
        {
            return Err(CogniGraphError::DocumentConflict(format!(
                "{accumulator} was accepted; the job writes nothing"
            )));
        }
        let writer = stored
            .as_ref()
            .and_then(|doc| doc.get("drafting_job"))
            .and_then(Value::as_str);
        if start > 0 && writer != Some(job_id) {
            let what = match (&stored, writer) {
                (None, _) => "was deleted".to_string(),
                (Some(_), Some(other)) => format!("now belongs to job `{other}`"),
                (Some(_), None) => {
                    "was replaced by a draft no job wrote (a synchronous draft or an edit)"
                        .to_string()
                }
            };
            return Err(CogniGraphError::DocumentConflict(format!(
                "{accumulator} {what} after this job's last checkpoint at document {start}; \
                 nothing was overwritten — retry with mode `restart` to draft from document 0"
            )));
        }
        if start == 0
            && let Some(doc) = &stored
            && let Some(other) = self.active_draft_writer(tenant, doc).await?
            && other != job_id
        {
            return Err(CogniGraphError::DocumentConflict(format!(
                "{accumulator} is being written by job `{other}`; cancel it or wait for it to \
                 finish before drafting the space again"
            )));
        }
        Ok(stored)
    }

    /// Fails when the stored draft is no longer the one the pass started
    /// from: another draft, an edit, a deletion or an acceptance landed while
    /// the completions ran.
    pub(super) async fn ensure_draft_unchanged(
        &self,
        scoped: &TenantScoped,
        space_type: &str,
        claimed: &Option<Value>,
    ) -> Result<(), CogniGraphError> {
        let current = scoped.get_document(SPACE_TYPE_DRAFTS, space_type).await?;
        if &current != claimed {
            return Err(CogniGraphError::DocumentConflict(format!(
                "draft `{SPACE_TYPE_DRAFTS}/{space_type}` changed while this pass ran; nothing \
                 was written"
            )));
        }
        if scoped
            .get_document(SPACE_TYPES, space_type)
            .await?
            .is_some()
        {
            return Err(CogniGraphError::DocumentConflict(format!(
                "space `{space_type}` already exists in `{SPACE_TYPES}` — it was accepted while \
                 this pass ran; nothing was written"
            )));
        }
        Ok(())
    }
}
