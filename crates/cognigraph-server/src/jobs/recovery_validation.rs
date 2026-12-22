//! Recovery validation.

use super::evaluation_source::JobOrigin;
use super::validation::INPUT_TOO_LARGE;
use super::*;

/// The refusal of a body whose execution is not that of its submitted input.
const EXECUTION_MISMATCH: &str = "the body's execution differs from its submitted input";

/// Split snapshots can carry either half, both halves, or neither.
pub(crate) struct JobOrigins {
    pub(crate) header: JobOrigin,
    pub(crate) body: JobOrigin,
}

impl JobManager {
    /// Validate a stored record during reconciliation. A terminal job other
    /// than an evaluation can never become promotion authority, so its
    /// header is enough and its frozen body stays unread; every other job is
    /// validated whole.
    pub(super) async fn validate_stored_job(
        &self,
        tenant: &str,
        incarnation: &str,
        collection: &str,
        header: &JobHeader,
    ) -> Result<(), CogniGraphError> {
        if header.status.terminal() && header.kind != JobKind::ConstructEvaluate {
            return validate_recoverable_header(header);
        }
        let job = self
            .get_raw_from(tenant, collection, &header.id)
            .await?
            .ok_or_else(|| CogniGraphError::DocumentNotFound {
                collection: collection.into(),
                key: header.id.clone(),
            })?;
        self.validate_recoverable_job(tenant, incarnation, &job)
    }

    pub(super) fn validate_recoverable_job(
        &self,
        tenant: &str,
        incarnation: &str,
        job: &JobRecord,
    ) -> Result<(), CogniGraphError> {
        // A pending cancellation schedules nothing. Checking work it will
        // not run would keep the job from ever finishing.
        // Terminal evaluations are checked below as promotion authority.
        // Historical progress alone must not block an unrelated tenant job.
        let terminal_evaluation = job.kind == JobKind::ConstructEvaluate && job.status.terminal();
        if job.status != JobStatus::CancelRequested && !terminal_evaluation {
            self.validate_stored_work(job)?;
        }
        self.validate_job(
            tenant,
            incarnation,
            job,
            JobOrigins {
                header: JobOrigin::Stored,
                body: JobOrigin::Stored,
            },
        )
    }

    /// Old imports may have frozen inconsistent lists, even with a
    /// matching total. Apply the same body and progress checks before
    /// scheduling batched work. Evaluations have their own recovery rules.
    pub(super) fn validate_stored_work(&self, job: &JobRecord) -> Result<(), CogniGraphError> {
        if job.body.payload.batch().is_some() {
            self.validate_snapshot_body(job, JobOrigin::Stored)
        } else {
            job.validate_progress(&job.body.payload)
        }
    }

    /// Check a body that a snapshot supplies for the stored header of job
    /// `id`, whose own body is missing or unreadable. The header's digest
    /// already ties the input to the job. An execution of another kind or
    /// schema generation does not belong to the header (409), whether or not
    /// the snapshot carries the header too; an execution that does not carry
    /// its own input contradicts itself (400), as for a body with no header.
    pub(crate) fn validate_repair_body(
        &self,
        id: &str,
        header: &JobHeader,
        body: &JobBody,
    ) -> Result<(), CogniGraphError> {
        header.validate_submission_key(id)?;
        execution_belongs(id, header.kind, header.schema_version, &body.payload)?;
        self.validate_detached_body(body)?;
        header.validate_progress(&body.payload)
    }

    /// Check the execution before freezing a body: it must carry what
    /// admission took from the submitted input, by copy or by a fixed default.
    /// What admission read from the store at the time (accepted neurons, the
    /// loaded space, a stored evaluation spec, frozen side-view keys) and the
    /// default sample cap cannot be checked again. Draft groups, however,
    /// are a deterministic projection of the submitted chunks.
    pub(crate) fn validate_detached_body(&self, body: &JobBody) -> Result<(), CogniGraphError> {
        validate_input_size(&body.input)?;
        if let Some((_, 0)) = body.payload.batch() {
            return Err(CogniGraphError::ValidationError(
                "job batch size must be positive".into(),
            ));
        }
        let mismatch = || CogniGraphError::ValidationError(EXECUTION_MISMATCH.into());
        // Use the same input shapes as admission. Checking only copied fields
        // would let an evaluation without chunks masquerade as a draft.
        let matches = match &body.payload {
            JobPayload::Ingest { chunks, .. } => {
                let input: IngestInput =
                    Deserialize::deserialize(&body.input).map_err(|_| mismatch())?;
                // Older stores could load a space whose id differed from the lookup key.
                (1..=MAX_INGEST_CHUNKS).contains(&input.chunks.len()) && input.chunks == *chunks
            }
            JobPayload::Draft {
                space_type,
                documents,
                sample_cap,
                ..
            } => {
                let input: DraftInput =
                    Deserialize::deserialize(&body.input).map_err(|_| mismatch())?;
                !input.chunks.is_empty()
                    && input.space_type == *space_type
                    && input.sample_cap.is_none_or(|cap| cap == *sample_cap)
                    && documents.len() <= MAX_DRAFT_DOCUMENTS
                    && crate::routes::construct::group_chunks_by_title(input.chunks) == *documents
            }
            JobPayload::SideviewsGenerate {
                collection,
                keys,
                text_field,
                count,
                regenerate,
                ..
            } => {
                let input: SideviewInput =
                    Deserialize::deserialize(&body.input).map_err(|_| mismatch())?;
                validate_sideview_source(collection, keys)?;
                input.collection == *collection
                    && input.text_field() == text_field
                    && input.count() == *count
                    && input.regenerate.unwrap_or(false) == *regenerate
            }
            JobPayload::Evaluate {
                eval,
                promotion_context,
            } => {
                let input = parse_evaluation_input(&body.input)?;
                if input.space_type != eval.space_id
                    || input.promotion_context.as_ref() != promotion_context.as_deref()
                {
                    return Err(mismatch());
                }
                if let Some(context) = promotion_context {
                    self.validate_evaluation_execution(eval, context)?;
                }
                // Omitted and null eval both use the frozen resolution. Compare
                // explicit facts exactly as scoring does. A promotion digest
                // normalizes Unicode and can merge distinct fact strings.
                input
                    .eval
                    .as_ref()
                    .is_none_or(|submitted| submitted == eval)
            }
        };
        if matches { Ok(()) } else { Err(mismatch()) }
    }

    /// Check the assembled record after comparing it with any frozen copies.
    /// A header-only import cannot correct a contradiction already in storage.
    pub(crate) fn validate_snapshot_body(
        &self,
        job: &JobRecord,
        origin: JobOrigin,
    ) -> Result<(), CogniGraphError> {
        self.validate_detached_body(&job.body)
            .map_err(|error| match (origin, error) {
                // Name the cause without echoing stored values: a parse or
                // fact error quotes the stored input. Only the status says
                // the body is already stored.
                (JobOrigin::Stored, CogniGraphError::ValidationError(cause)) => {
                    let cause = if cause == EXECUTION_MISMATCH || cause.starts_with(INPUT_TOO_LARGE)
                    {
                        cause
                    } else {
                        "its submitted input or frozen evaluation is invalid".into()
                    };
                    CogniGraphError::DocumentConflict(format!(
                        "stored body of job `{}` cannot be kept: {cause}",
                        job.id
                    ))
                }
                (_, error) => error,
            })?;
        // Check the cursor only once this execution belongs to the header
        // and its own input. Preserve the more specific repair errors.
        job.validate_progress(&job.body.payload)
    }

    pub(super) fn validate_evaluation_execution(
        &self,
        eval: &EvalSpec,
        context: &crate::promotions::PromotionContext,
    ) -> Result<String, CogniGraphError> {
        let (expected, forbidden) = validate_promotion_eval_spec(eval)?;
        let digest = crate::promotions::canonical_digest(eval)?;
        context.validate(&eval.space_id, &digest, expected, forbidden)?;
        context.validate_runtime_backend(self.raw_backend.backend_name())?;
        Ok(digest)
    }

    // A snapshot can supply a header and use execution data already in storage.
    // Never attribute an incoming digest or result to the stored job.
    fn validate_job(
        &self,
        tenant: &str,
        incarnation: &str,
        job: &JobRecord,
        origins: JobOrigins,
    ) -> Result<(), CogniGraphError> {
        let actual = job.body.payload.kind();
        if actual != job.kind {
            return Err(kind_mismatch(&job.id, job.kind, actual));
        }
        match (&job.body.payload, job.schema_version) {
            (
                JobPayload::Evaluate {
                    eval,
                    promotion_context: Some(context),
                },
                schema_version,
            ) if job.kind == JobKind::ConstructEvaluate
                && matches!(
                    (schema_version, context.schema_version),
                    (
                        M21_JOB_SCHEMA_VERSION,
                        crate::promotions::M21_PROMOTION_CONTEXT_SCHEMA_VERSION
                    ) | (
                        M22_JOB_SCHEMA_VERSION,
                        crate::promotions::M22_PROMOTION_CONTEXT_SCHEMA_VERSION
                    ) | (
                        M23_JOB_SCHEMA_VERSION,
                        crate::promotions::M23_PROMOTION_CONTEXT_SCHEMA_VERSION
                    )
                ) =>
            {
                self.validate_evaluation_execution(eval, context)
                    .map_err(|error| origins.body.evaluation_error(&job.id, error))?;
                if job.status == JobStatus::Succeeded {
                    self.promotion_evaluation_source_from_job(
                        tenant,
                        incarnation,
                        job.clone(),
                        origins.header,
                    )
                    .map_err(|error| match error {
                        // This verifies the record already read. A digest
                        // mismatch here is a conflict, not a store failure.
                        CogniGraphError::BackendError(reason) => {
                            CogniGraphError::DocumentConflict(reason)
                        }
                        other => origins.header.evaluation_error(&job.id, other),
                    })?;
                } else if !job.input_digest_matches()? {
                    return Err(input_digest_mismatch(job));
                } else if job
                    .result
                    .as_ref()
                    .and_then(|result| result.get("artifact_consumption"))
                    .is_some()
                {
                    return Err(CogniGraphError::DocumentConflict(format!(
                        "non-succeeded verified-artifact job `{}` carries a consumption receipt",
                        job.id
                    )));
                }
            }
            (_, JOB_SCHEMA_VERSION) => {
                // Replay compares this digest with the request. A header that
                // contradicts its body would answer a resubmission with 409.
                if !job.input_digest_matches()? {
                    return Err(input_digest_mismatch(job));
                }
                if matches!(
                    &job.body.payload,
                    JobPayload::Evaluate {
                        promotion_context: Some(context),
                        ..
                    } if matches!(
                        context.schema_version,
                        crate::promotions::M21_PROMOTION_CONTEXT_SCHEMA_VERSION
                            | crate::promotions::M22_PROMOTION_CONTEXT_SCHEMA_VERSION
                            | crate::promotions::M23_PROMOTION_CONTEXT_SCHEMA_VERSION
                    )
                ) {
                    return Err(CogniGraphError::DocumentConflict(format!(
                        "legacy job `{}` carries a verified-artifact promotion context",
                        job.id
                    )));
                }
                if job
                    .result
                    .as_ref()
                    .and_then(|result| result.get("artifact_consumption"))
                    .is_some()
                {
                    return Err(CogniGraphError::DocumentConflict(format!(
                        "legacy job `{}` carries a verified-artifact consumption receipt",
                        job.id
                    )));
                }
            }
            _ => {
                return Err(CogniGraphError::DocumentConflict(format!(
                    "job `{}` has unsupported schema/payload generation",
                    job.id
                )));
            }
        }
        Ok(())
    }

    /// Validate one incoming Native snapshot job before any backend import.
    ///
    /// M21-M23 job schemas are potential promotion authority even when no evidence
    /// references it yet, so hot and archived records must fail closed on
    /// malformed contexts, receipts, or result bindings at preflight time.
    pub(crate) fn validate_snapshot_job(
        &self,
        tenant: &str,
        incarnation: &str,
        key: &str,
        job: &JobRecord,
        archived: bool,
        origins: JobOrigins,
    ) -> Result<(), CogniGraphError> {
        job.validate_submission_key(key)?;
        if job.tenant != tenant || job.tenant_incarnation != incarnation {
            return Err(CogniGraphError::DocumentConflict(format!(
                "snapshot job `{key}` has a foreign or mismatched identity"
            )));
        }
        if archived {
            validate_archive_record(job)?;
        } else if job.archived_at_ms.is_some() {
            return Err(CogniGraphError::DocumentConflict(format!(
                "hot snapshot job `{key}` is marked archived"
            )));
        }
        self.validate_job(tenant, incarnation, job, origins)
    }
}

fn kind_mismatch(id: &str, kind: JobKind, actual: JobKind) -> CogniGraphError {
    let name = |kind: JobKind| json!(kind).as_str().unwrap_or_default().to_string();
    CogniGraphError::DocumentConflict(format!(
        "job `{id}` is a {} job, but its execution runs {}",
        name(kind),
        name(actual)
    ))
}

/// Whether an execution can belong to a header of this kind and schema
/// generation, by the rule `validate_job` applies to a whole job: a verified
/// evaluation carries the context of its generation, and a job of the
/// original schema carries none of those contexts.
fn execution_belongs(
    id: &str,
    kind: JobKind,
    schema_version: u32,
    payload: &JobPayload,
) -> Result<(), CogniGraphError> {
    let actual = payload.kind();
    if actual != kind {
        return Err(kind_mismatch(id, kind, actual));
    }
    let context = match payload {
        JobPayload::Evaluate {
            promotion_context: Some(context),
            ..
        } => Some(context.schema_version),
        _ => None,
    };
    let verified = matches!(
        (schema_version, context),
        (
            M21_JOB_SCHEMA_VERSION,
            Some(crate::promotions::M21_PROMOTION_CONTEXT_SCHEMA_VERSION)
        ) | (
            M22_JOB_SCHEMA_VERSION,
            Some(crate::promotions::M22_PROMOTION_CONTEXT_SCHEMA_VERSION)
        ) | (
            M23_JOB_SCHEMA_VERSION,
            Some(crate::promotions::M23_PROMOTION_CONTEXT_SCHEMA_VERSION)
        )
    );
    let original = schema_version == JOB_SCHEMA_VERSION
        && !matches!(
            context,
            Some(
                crate::promotions::M21_PROMOTION_CONTEXT_SCHEMA_VERSION
                    | crate::promotions::M22_PROMOTION_CONTEXT_SCHEMA_VERSION
                    | crate::promotions::M23_PROMOTION_CONTEXT_SCHEMA_VERSION
            )
        );
    if verified || original {
        Ok(())
    } else {
        Err(CogniGraphError::DocumentConflict(format!(
            "job `{id}` has unsupported schema/payload generation"
        )))
    }
}

/// A job whose header digest is not the digest of its kind and input: a
/// replay of its request would be refused as another request.
fn input_digest_mismatch(job: &JobRecord) -> CogniGraphError {
    CogniGraphError::DocumentConflict(format!(
        "job `{}` input digest mismatch: the header's digest is not that of its input",
        job.id
    ))
}

/// The header checks `validate_recoverable_job` makes for a job whose
/// payload is not an evaluation: only the original schema generation, and no
/// verified-artifact consumption receipt.
pub(super) fn validate_recoverable_header(header: &JobHeader) -> Result<(), CogniGraphError> {
    if header.schema_version != JOB_SCHEMA_VERSION {
        return Err(CogniGraphError::DocumentConflict(format!(
            "job `{}` has unsupported schema/payload generation",
            header.id
        )));
    }
    if header
        .result
        .as_ref()
        .and_then(|result| result.get("artifact_consumption"))
        .is_some()
    {
        return Err(CogniGraphError::DocumentConflict(format!(
            "legacy job `{}` carries a verified-artifact consumption receipt",
            header.id
        )));
    }
    Ok(())
}
