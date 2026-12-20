//! Recovery validation.

use super::evaluation_source::JobOrigin;
use super::*;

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
        execution_belongs(id, header.kind, header.schema_version, &body.payload)?;
        self.validate_detached_body(body)
    }

    /// Check the execution before freezing a body: it must carry what
    /// admission took from the submitted input, by copy or by a fixed default.
    /// What admission read from the store at the time (accepted neurons, the
    /// loaded space, a stored evaluation spec, frozen side-view keys) and the
    /// draft grouping and default sample cap cannot be checked again.
    pub(crate) fn validate_detached_body(&self, body: &JobBody) -> Result<(), CogniGraphError> {
        let submitted_context = !body.input["promotion_context"].is_null();
        let mismatch = || {
            CogniGraphError::ValidationError(
                "the body's execution differs from its submitted input".into(),
            )
        };
        let input_field = |field: &str| body.input.get(field).and_then(Value::as_str);
        let JobPayload::Evaluate {
            eval,
            promotion_context,
        } = &body.payload
        else {
            // Only evaluation submissions accept a promotion context.
            if submitted_context {
                return Err(mismatch());
            }
            let copied = match &body.payload {
                JobPayload::Ingest { chunks, .. } => {
                    let submitted = body
                        .input
                        .get("chunks")
                        .cloned()
                        .and_then(|chunks| serde_json::from_value::<Vec<Chunk>>(chunks).ok());
                    submitted.is_some_and(|submitted| {
                        serde_json::to_value(submitted).ok() == serde_json::to_value(chunks).ok()
                    })
                }
                JobPayload::Draft {
                    space_type,
                    sample_cap,
                    ..
                } => {
                    input_field("space_type") == Some(space_type.as_str())
                        && stated(&body.input, "sample_cap")
                            .is_none_or(|cap| cap.as_u64() == Some(*sample_cap as u64))
                }
                JobPayload::SideviewsGenerate {
                    collection,
                    text_field,
                    count,
                    regenerate,
                    ..
                } => {
                    let submitted_count = match stated(&body.input, "count") {
                        Some(count) => count.as_u64(),
                        None => Some(12),
                    };
                    let submitted_field = input_field("text_field")
                        .filter(|field| !field.trim().is_empty())
                        .unwrap_or("text");
                    let submitted_regenerate = match stated(&body.input, "regenerate") {
                        Some(regenerate) => regenerate.as_bool(),
                        None => Some(false),
                    };
                    input_field("collection") == Some(collection.as_str())
                        && submitted_count.map(|count| count.clamp(1, 50)) == Some(*count as u64)
                        && submitted_field == text_field
                        && submitted_regenerate == Some(*regenerate)
                }
                JobPayload::Evaluate { .. } => unreachable!("handled above"),
            };
            return if copied { Ok(()) } else { Err(mismatch()) };
        };
        if promotion_context.is_none() && !submitted_context {
            // A legacy diagnostic: admission refused another space and froze
            // an inline spec as submitted.
            let same_spec = match stated(&body.input, "eval") {
                Some(submitted) => serde_json::from_value::<EvalSpec>(submitted.clone())
                    .ok()
                    .map(|submitted| crate::promotions::canonical_digest(&submitted))
                    .transpose()?
                    .is_some_and(|submitted| {
                        crate::promotions::canonical_digest(eval).is_ok_and(|own| own == submitted)
                    }),
                None => true,
            };
            return if input_field("space_type") == Some(eval.space_id.as_str()) && same_spec {
                Ok(())
            } else {
                Err(mismatch())
            };
        }
        let input = parse_evaluation_input(&body.input)?;
        let context = promotion_context.as_deref().ok_or_else(mismatch)?;
        if input.space_type != eval.space_id || input.promotion_context.as_ref() != Some(context) {
            return Err(mismatch());
        }
        let digest = self.validate_evaluation_execution(eval, context)?;
        // An omitted or null eval was resolved at admission. Never consult
        // the current stored spec while restoring that frozen execution.
        if let Some(submitted) = input.eval
            && crate::promotions::canonical_digest(&submitted)? != digest
        {
            return Err(mismatch());
        }
        Ok(())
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
        if job.id != key || job.tenant != tenant || job.tenant_incarnation != incarnation {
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

/// A field of a job input that the request stated: present and not null.
fn stated<'a>(input: &'a Value, field: &str) -> Option<&'a Value> {
    input.get(field).filter(|value| !value.is_null())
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
