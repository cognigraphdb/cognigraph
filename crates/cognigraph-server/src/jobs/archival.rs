//! Archival.

use super::*;

impl JobManager {
    #[allow(clippy::too_many_arguments)]
    pub async fn archive_terminal(
        &self,
        tenant: &str,
        incarnation: &str,
        actor: JobActor,
        before_ms: Option<u64>,
        limit: Option<usize>,
        cursor: Option<&str>,
        dry_run: bool,
        reason: Option<String>,
    ) -> Result<ArchiveResult, CogniGraphError> {
        validate_reason(reason.as_deref())?;
        self.ensure_repository(tenant).await?;
        let limit = limit
            .unwrap_or_else(|| self.archive_batch_size.load(Ordering::Relaxed))
            .clamp(1, MAX_JOB_OPERATOR_BATCH);
        // The cursor carries the cutoff it was issued under, so a caller that
        // leaves `before_ms` to the server keeps one cutoff across pages.
        let fingerprint = digest_bytes(format!("{tenant}\0{incarnation}\0{dry_run}").as_bytes());
        let resumed = cursor
            .map(|cursor| decode_archive_cursor(cursor, &fingerprint))
            .transpose()?;
        let before_ms = match (resumed.as_ref(), before_ms) {
            (Some((issued, _)), Some(requested)) if *issued != requested => {
                return Err(CogniGraphError::ValidationError(
                    "invalid or stale archive cursor: it was issued for a different before_ms"
                        .into(),
                ));
            }
            (Some((issued, _)), _) => *issued,
            (None, Some(requested)) => requested,
            (None, None) => now_millis().saturating_sub(
                self.retention_secs
                    .load(Ordering::Relaxed)
                    .saturating_mul(1_000),
            ),
        };
        let after = resumed.map(|(_, key)| key);
        let scan_limit = limit.saturating_mul(16).clamp(64, MAX_JOB_CURSOR_SCAN);
        let fields = [
            "id",
            "tenant",
            "tenant_incarnation",
            "status",
            "finished_at_ms",
            "archived_at_ms",
        ]
        .map(str::to_string);
        let _guard = self.transition_lock.lock().await;
        let page = CURRENT_TENANT
            .scope(
                tenant.into(),
                self.raw_backend.list_documents_after_key(
                    JOBS_COLLECTION,
                    after.as_deref(),
                    &fields,
                    scan_limit,
                ),
            )
            .await?;
        let page_len = page.len();
        let mut result = ArchiveResult {
            dry_run,
            before_ms,
            scanned: 0,
            eligible: 0,
            archived: 0,
            next_cursor: None,
        };
        let mut last_key = after;
        for summary in page {
            let key = summary
                .get("_key")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    CogniGraphError::BackendError(
                        "job archive scan returned a row without `_key`".into(),
                    )
                })?
                .to_string();
            last_key = Some(key.clone());
            result.scanned += 1;
            if summary.get("tenant").and_then(Value::as_str) != Some(tenant)
                || summary.get("tenant_incarnation").and_then(Value::as_str) != Some(incarnation)
            {
                continue;
            }
            let status: JobStatus =
                serde_json::from_value(summary.get("status").cloned().ok_or_else(|| {
                    CogniGraphError::BackendError(format!(
                        "job `{key}` is missing status during archival"
                    ))
                })?)?;
            let finished = summary.get("finished_at_ms").and_then(Value::as_u64);
            if !status.terminal()
                || finished.is_none_or(|finished| finished > before_ms)
                || summary
                    .get("archived_at_ms")
                    .is_some_and(|value| !value.is_null())
            {
                continue;
            }
            result.eligible += 1;
            if !dry_run {
                let mut job = self
                    .header_with_stored_body(tenant, &key)
                    .await?
                    .ok_or_else(|| CogniGraphError::DocumentNotFound {
                        collection: JOBS_COLLECTION.into(),
                        key: key.clone(),
                    })?;
                let archived_at = now_millis();
                job.archived_at_ms = Some(archived_at);
                job.updated_at_ms = archived_at;
                job.push_event(
                    "archived",
                    actor.clone(),
                    Some(job.status),
                    Some(job.status),
                    reason.clone(),
                );
                let archived = self.copy_to_archive(tenant, &job).await?;
                if let Err(error) = self.upsert_catalog(tenant, &archived).await {
                    self.catalog_errors
                        .lock()
                        .recover()
                        .insert(tenant.into(), error.to_string());
                    return Err(error);
                }
                CURRENT_TENANT
                    .scope(
                        tenant.into(),
                        self.raw_backend.delete_document(JOBS_COLLECTION, &job.id),
                    )
                    .await?;
                self.metrics.archived.fetch_add(1, Ordering::Relaxed);
                result.archived += 1;
            }
            if result.eligible == limit {
                result.next_cursor = last_key
                    .as_deref()
                    .map(|key| encode_archive_cursor(&fingerprint, before_ms, key));
                return Ok(result);
            }
        }
        if page_len == scan_limit {
            result.next_cursor = last_key
                .as_deref()
                .map(|key| encode_archive_cursor(&fingerprint, before_ms, key));
        }
        Ok(result)
    }
}

fn encode_archive_cursor(fingerprint: &str, before_ms: u64, key: &str) -> String {
    encode_scoped_cursor("archive", fingerprint, &format!("{before_ms}:{key}"))
}

fn decode_archive_cursor(
    cursor: &str,
    fingerprint: &str,
) -> Result<(u64, String), CogniGraphError> {
    let position = decode_cursor(cursor, "archive", fingerprint)?;
    position
        .split_once(':')
        .and_then(|(cutoff, key)| Some((cutoff.parse().ok()?, key)))
        .filter(|(_, key)| !key.is_empty())
        .map(|(cutoff, key)| (cutoff, key.to_string()))
        .ok_or_else(|| CogniGraphError::ValidationError("invalid or stale archive cursor".into()))
}
