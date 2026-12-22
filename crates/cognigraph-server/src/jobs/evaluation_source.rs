//! Evaluation source.

use super::*;

#[derive(Clone, Copy)]
pub(crate) enum JobOrigin {
    Stored,
    Incoming,
}

impl JobOrigin {
    pub(super) fn evaluation_error(self, id: &str, error: CogniGraphError) -> CogniGraphError {
        match (self, error) {
            (Self::Stored, CogniGraphError::ValidationError(_)) => invalid_stored_evaluation(id),
            (_, error) => error,
        }
    }
}

/// This boundary is reached only after reading an authoritative record.
/// Keep caller validation errors for incoming jobs and avoid echoing stored
/// questions or fact text in a decision response.
fn invalid_stored_evaluation(id: &str) -> CogniGraphError {
    CogniGraphError::DocumentConflict(format!(
        "authoritative evaluation job `{id}` failed promotion validation"
    ))
}

/// Why no promotion evaluation source could be produced.
#[derive(Debug)]
pub(crate) enum EvaluationSourceError {
    /// The job store could not be read.
    Store(CogniGraphError),
    /// A stored record of the job was read and contradicts itself, does not
    /// parse or lacks its body. The caller did nothing wrong.
    Damaged(CogniGraphError),
    /// The job was read and is not one that can be promoted.
    Refused(CogniGraphError),
}

impl EvaluationSourceError {
    #[cfg(test)]
    pub(crate) fn into_inner(self) -> CogniGraphError {
        match self {
            Self::Store(error) | Self::Damaged(error) | Self::Refused(error) => error,
        }
    }
}

impl JobManager {
    pub async fn get(
        &self,
        tenant: &str,
        incarnation: &str,
        id: &str,
    ) -> Result<JobRecord, CogniGraphError> {
        self.ensure_repository(tenant).await?;
        let job = self.get_raw_any(tenant, id).await?.ok_or_else(|| {
            CogniGraphError::DocumentNotFound {
                collection: "jobs".into(),
                key: id.into(),
            }
        })?;
        if job.tenant != tenant || job.tenant_incarnation != incarnation {
            return Err(CogniGraphError::DocumentNotFound {
                collection: "jobs".into(),
                key: id.into(),
            });
        }
        Ok(job)
    }

    /// Load the authoritative promotion-grade projection of one succeeded
    /// deterministic evaluation. Legacy jobs and nonterminal/other job kinds
    /// fail closed; callers never supply score projections themselves.
    #[cfg(test)]
    pub async fn promotion_evaluation_source(
        &self,
        tenant: &str,
        incarnation: &str,
        id: &str,
    ) -> Result<crate::promotions::PromotionEvaluationSource, CogniGraphError> {
        self.checked_promotion_evaluation_source(tenant, incarnation, id)
            .await
            .map_err(EvaluationSourceError::into_inner)
    }

    /// `promotion_evaluation_source`, telling a job store that could not be
    /// read from a damaged job and from one that was read and refused. Reads
    /// the archive copy first, as `get` does.
    pub(crate) async fn checked_promotion_evaluation_source(
        &self,
        tenant: &str,
        incarnation: &str,
        id: &str,
    ) -> Result<crate::promotions::PromotionEvaluationSource, EvaluationSourceError> {
        use EvaluationSourceError::{Damaged, Refused, Store};
        self.ensure_repository(tenant).await.map_err(Store)?;
        let mut stored = None;
        for (collection, archived) in storage::JOB_LOOKUP {
            let read = CURRENT_TENANT
                .scope(tenant.into(), self.raw_backend.get_document(collection, id))
                .await;
            self.record_data_error(tenant, &read);
            let Some(value) = read.map_err(Store)? else {
                continue;
            };
            // Header and body parse on their own, so that the error names the
            // record it is about.
            let named = |error| unparseable(collection, id, error);
            let parsed = if inline_body(&value) {
                serde_json::from_value::<JobRecord>(value).map_err(named)
            } else {
                let body = CURRENT_TENANT
                    .scope(
                        tenant.into(),
                        self.raw_backend.get_document(JOB_BODIES_COLLECTION, id),
                    )
                    .await;
                self.record_data_error(tenant, &body);
                let body = body.map_err(Store)?.ok_or_else(|| bodies::missing_body(id));
                self.record_data_error(tenant, &body);
                let body = body.map_err(Damaged)?;
                serde_json::from_value(value)
                    .map_err(named)
                    .and_then(|header| {
                        let body = serde_json::from_value(body)
                            .map_err(|error| unparseable(JOB_BODIES_COLLECTION, id, error))?;
                        Ok(JobRecord {
                            header,
                            body: Arc::new(body),
                            body_stored: true,
                        })
                    })
            };
            self.record_data_error(tenant, &parsed);
            let job = parsed.map_err(Damaged)?;
            if archived {
                validate_archive_record(&job).map_err(Damaged)?;
            }
            stored = Some(job);
            break;
        }
        let job = stored
            .filter(|job| job.tenant == tenant && job.tenant_incarnation == incarnation)
            .ok_or_else(|| {
                Refused(CogniGraphError::DocumentNotFound {
                    collection: "jobs".into(),
                    key: id.into(),
                })
            })?;
        self.promotion_evaluation_source_from_job(tenant, incarnation, job, JobOrigin::Stored)
            .map_err(|error| match error {
                // This pure projection reports a stored digest mismatch as
                // a job health error. For promotion it is a durable conflict.
                // Actual store failures have already returned through Store.
                CogniGraphError::BackendError(message) => {
                    Damaged(CogniGraphError::DocumentConflict(message))
                }
                CogniGraphError::ValidationError(_) => Damaged(invalid_stored_evaluation(id)),
                error => Refused(error),
            })
    }

    pub(crate) fn promotion_evaluation_source_from_snapshot_job(
        &self,
        tenant: &str,
        incarnation: &str,
        job: JobRecord,
        archived: bool,
        origin: JobOrigin,
    ) -> Result<crate::promotions::PromotionEvaluationSource, CogniGraphError> {
        if job.tenant != tenant || job.tenant_incarnation != incarnation {
            return Err(CogniGraphError::DocumentConflict(
                "snapshot promotion source job belongs to another tenant incarnation".into(),
            ));
        }
        if archived {
            validate_archive_record(&job)?;
        }
        let id = job.id.clone();
        self.promotion_evaluation_source_from_job(tenant, incarnation, job, origin)
            .map_err(|error| match error {
                // Stored digest damage still records job health inside the projection.
                CogniGraphError::BackendError(message) => {
                    CogniGraphError::DocumentConflict(message)
                }
                error => origin.evaluation_error(&id, error),
            })
    }

    pub(super) fn promotion_evaluation_source_from_job(
        &self,
        tenant: &str,
        incarnation: &str,
        job: JobRecord,
        origin: JobOrigin,
    ) -> Result<crate::promotions::PromotionEvaluationSource, CogniGraphError> {
        let id = job.id.clone();
        if job.tenant != tenant || job.tenant_incarnation != incarnation {
            return Err(CogniGraphError::DocumentConflict(format!(
                "job `{id}` belongs to another tenant incarnation"
            )));
        }
        if job.kind != JobKind::ConstructEvaluate || job.status != JobStatus::Succeeded {
            return Err(CogniGraphError::DocumentConflict(format!(
                "job `{id}` is not a succeeded construct.evaluate job"
            )));
        }
        let JobPayload::Evaluate {
            eval,
            promotion_context: Some(context),
        } = &job.body.payload
        else {
            return Err(CogniGraphError::DocumentConflict(format!(
                "job `{id}` has no frozen M18 PromotionContext"
            )));
        };
        match (job.schema_version, context.schema_version) {
            (M23_JOB_SCHEMA_VERSION, crate::promotions::M23_PROMOTION_CONTEXT_SCHEMA_VERSION)
            | (M22_JOB_SCHEMA_VERSION, crate::promotions::M22_PROMOTION_CONTEXT_SCHEMA_VERSION)
            | (M21_JOB_SCHEMA_VERSION, crate::promotions::M21_PROMOTION_CONTEXT_SCHEMA_VERSION)
            | (JOB_SCHEMA_VERSION, crate::promotions::PROMOTION_CONTEXT_SCHEMA_VERSION)
            | (JOB_SCHEMA_VERSION, crate::promotions::M19_PROMOTION_CONTEXT_SCHEMA_VERSION)
            | (JOB_SCHEMA_VERSION, crate::promotions::M20_PROMOTION_CONTEXT_SCHEMA_VERSION) => {}
            _ => {
                return Err(CogniGraphError::DocumentConflict(format!(
                    "job `{id}` schema does not match its promotion-context generation"
                )));
            }
        }
        let eval_spec_digest = self.validate_evaluation_execution(eval, context)?;
        let result = job.result.as_ref().ok_or_else(|| {
            CogniGraphError::DocumentConflict(format!(
                "succeeded evaluation job `{id}` has no result"
            ))
        })?;
        let artifact_consumption: Option<
            Box<crate::artifact_consumption::ArtifactConsumptionReceipt>,
        > = result
            .get("artifact_consumption")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|error| {
                CogniGraphError::DocumentConflict(format!(
                    "evaluation job `{id}` has malformed artifact consumption receipt: {}",
                    shape_problem(&error)
                ))
            })?;
        if artifact_consumption.as_deref().is_some_and(|receipt| {
            receipt.tenant != tenant || receipt.tenant_incarnation != incarnation
        }) {
            return Err(CogniGraphError::DocumentConflict(format!(
                "evaluation job `{id}` consumption receipt belongs to another tenant incarnation"
            )));
        }
        if let Some(receipt) = &artifact_consumption {
            receipt.validate_resolved_eval_spec(eval)?;
            let mut evaluation_result = result.clone();
            evaluation_result
                .as_object_mut()
                .ok_or_else(|| {
                    CogniGraphError::DocumentConflict(format!(
                        "evaluation job `{id}` result is not an object"
                    ))
                })?
                .remove("artifact_consumption");
            receipt.validate_evaluation_result(&evaluation_result)?;
        }
        let count = |pointer: &str| {
            result
                .pointer(pointer)
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    CogniGraphError::DocumentConflict(format!(
                        "evaluation job `{id}` has malformed result field `{pointer}`"
                    ))
                })
        };
        let strings = |field: &str| {
            result
                .get(field)
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    CogniGraphError::DocumentConflict(format!(
                        "evaluation job `{id}` has malformed result field `{field}`"
                    ))
                })?
                .iter()
                .map(|value| {
                    value.as_str().map(str::to_string).ok_or_else(|| {
                        CogniGraphError::DocumentConflict(format!(
                            "evaluation job `{id}` result `{field}` contains a non-string"
                        ))
                    })
                })
                .collect::<Result<Vec<_>, _>>()
        };
        if result.get("space_type").and_then(Value::as_str) != Some(eval.space_id.as_str()) {
            return Err(CogniGraphError::DocumentConflict(format!(
                "evaluation job `{id}` result space does not match its frozen EvalSpec"
            )));
        }
        let context_digest = context.digest()?;
        let execution_payload_digest = crate::promotions::canonical_digest(&job.body.payload)?;
        let result_digest = crate::promotions::canonical_digest(result)?;
        if !job.input_digest_matches()? {
            if matches!(origin, JobOrigin::Incoming) {
                return Err(CogniGraphError::DocumentConflict(format!(
                    "snapshot evaluation job `{id}` input digest mismatch"
                )));
            }
            let error = CogniGraphError::BackendError(format!(
                "authoritative evaluation job `{id}` input digest mismatch"
            ));
            self.data_errors
                .lock()
                .recover()
                .insert(tenant.into(), error.to_string());
            return Err(error);
        }
        let input_digest = if job.input_digest.starts_with("sha256:") {
            job.input_digest.clone()
        } else {
            format!("sha256:{}", job.input_digest)
        };
        let source = crate::promotions::PromotionEvaluationSource {
            job_id: job.id.clone(),
            attempt: job.attempt,
            recoveries: job.recoveries,
            actor: serde_json::to_value(&job.actor)?,
            input_digest,
            execution_payload_digest,
            eval_spec_digest,
            context_digest,
            result_digest,
            artifact_consumption,
            context: context.as_ref().clone(),
            recall: crate::promotions::CountMetric {
                found: count("/recall/found")?,
                total: count("/recall/total")?,
            },
            restraint: crate::promotions::ViolationMetric {
                violations: count("/restraint/violations")?,
                total: count("/restraint/total")?,
            },
            missing: crate::promotions::sorted_fact_lines(strings("missing")?),
            violations: crate::promotions::sorted_fact_lines(strings("violations")?),
            finished_at_ms: job.finished_at_ms.ok_or_else(|| {
                CogniGraphError::DocumentConflict(format!(
                    "succeeded evaluation job `{id}` has no finished timestamp"
                ))
            })?,
        };
        source.validate()?;
        // Before receipts, workers could omit the derived flags. Keep the
        // original result digest, but reject contradictory claims even if
        // an independent replay repeats the same error.
        for (field, expected) in [
            ("recall_ok", source.recall.found == source.recall.total),
            ("restraint_ok", source.restraint.violations == 0),
        ] {
            if let Some(value) = result.get(field)
                && value.as_bool() != Some(expected)
            {
                return Err(CogniGraphError::ValidationError(format!(
                    "evaluation job `{id}` has an invalid {field} flag"
                )));
            }
        }
        Ok(source)
    }
}
