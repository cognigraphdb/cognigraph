//! Generation build.

use super::generation_queries::GenerationSummary;
use super::*;

impl PromotionManager {
    pub async fn build_semantic_repair_generation(
        &self,
        cas: &LocalArtifactCas,
        tenant: &str,
        incarnation: &str,
        actor: GovernanceActor,
        idempotency_key: &str,
        request: BuildSemanticRepairGenerationRequest,
    ) -> Result<MaterializationMutation<SemanticRepairGenerationRecord>, CogniGraphError> {
        require_native_atomic_backend(self)?;
        actor.require_role(Role::Promoter)?;
        validate_idempotency_key(idempotency_key)?;
        request.target.validate()?;
        validate_record_id(
            "expected_promotion_head_decision_id",
            &request.expected_promotion_head_decision_id,
        )?;
        self.ensure_repository(tenant).await?;
        self.ensure_governance_repository(tenant).await?;
        self.ensure_semantic_repair_repository(tenant).await?;
        self.ensure_materialized_repair_repository(tenant).await?;

        let key_hash = digest_bytes(idempotency_key.as_bytes());
        let request_digest = canonical_digest(&request)?;
        let pinned = {
            let _guard = self.transition_lock.lock(tenant).await;
            let summaries = self
                .generation_summaries_locked(tenant, incarnation)
                .await?;
            if let Some(existing) = self
                .generation_by_idempotency_locked(tenant, &summaries, &key_hash)
                .await?
            {
                self.validate_stored_semantic_repair_generation(&existing, tenant, incarnation)
                    .await?;
                if existing.created_by == actor && existing.request_digest == request_digest {
                    self.record_m26_generation(true);
                    return Ok(MaterializationMutation {
                        record: existing,
                        replayed: true,
                    });
                }
                return Err(conflict(
                    "M26 generation Idempotency-Key already names another request or actor",
                ));
            }
            self.pin_materialization_authority_locked(
                tenant,
                incarnation,
                &request.target,
                &request.expected_promotion_head_decision_id,
            )
            .await?
        };

        let GenerationSources {
            candidate_original,
            candidate_derivation,
            candidate_replay_derivation,
            ..
        } = GenerationSources::of(&pinned.evidence)?;

        let corpus_entry = candidate_derivation
            .corpus_manifest
            .entries
            .iter()
            .find(|entry| entry.logical_path == CORPUS_ENTRYPOINT)
            .ok_or_else(|| conflict("M26 candidate corpus manifest has no corpus.json"))?;
        if corpus_entry.blob_digest != candidate_derivation.corpus_blob_digest
            || corpus_entry.byte_length > MAX_M26_CANONICAL_GENERATION_BYTES as u64 * 4
        {
            return Err(conflict(
                "M26 candidate corpus entry does not match its derivation receipt",
            ));
        }
        let mut budget = cas.begin_evaluation(tenant, incarnation)?;
        let verified = cas
            .verify_blob(
                &mut budget,
                &corpus_entry.blob_digest,
                corpus_entry.byte_length,
                Some(MAX_M26_CANONICAL_GENERATION_BYTES as u64 * 4),
            )
            .await?;
        let corpus_bytes = verified
            .retained_bytes
            .ok_or_else(|| conflict("M26 verified corpus bytes were not retained"))?;
        let chunks = {
            let semantic_digest = candidate_derivation.corpus_semantic_digest.clone();
            let blob_digest = corpus_entry.blob_digest.clone();
            let context = candidate_original.context.clone();
            cpu_stage("generation-corpus", move || {
                let corpus: PreparedChunkCorpusArtifact = serde_json::from_slice(&corpus_bytes)
                    .map_err(|error| {
                        validation(format!("invalid M26 prepared corpus JSON: {error}"))
                    })?;
                // Bytes equal to their canonical form are their own canonical
                // digest input.
                if canonical_json_bytes(&corpus)? != corpus_bytes
                    || digest_bytes(&corpus_bytes) != semantic_digest
                    || semantic_digest != blob_digest
                {
                    return Err(conflict(
                        "M26 prepared corpus bytes are not the exact canonical verified corpus",
                    ));
                }
                corpus.materialization_chunks(&context)
            })
            .await?
        };
        if chunks.len() > MAX_M26_CHUNKS {
            return Err(capacity(format!(
                "M26 generation has {} chunks, exceeding the {MAX_M26_CHUNKS} chunk limit",
                chunks.len()
            )));
        }
        let (effective, vetoes, resolved_digest) = pinned
            .semantic
            .revision
            .candidate
            .resolve_materialization(&candidate_original.context, &chunks)?;
        if resolved_digest != candidate_derivation.resolved_config_digest {
            return Err(conflict(
                "M26 resolved configuration differs from the M22/M23 authority",
            ));
        }
        if candidate_replay_derivation.deriver_version != candidate_derivation.deriver_version {
            return Err(conflict(
                "M26 candidate receipts name different deriver versions",
            ));
        }
        let grounding = crate::artifact_consumption::grounding_revision_for_deriver(
            &candidate_derivation.deriver_version,
        )?;
        let derived = derive_materialized_graph(
            &request.target.space_type,
            &chunks,
            &effective,
            &vetoes,
            materialization_options(grounding),
        )
        .await
        .map_err(|error| match error {
            MaterializationError::EntityLimitExceeded { .. }
            | MaterializationError::ChunkLimitExceeded { .. }
            | MaterializationError::MentionLimitExceeded { .. }
            | MaterializationError::FactOccurrenceLimitExceeded { .. }
            | MaterializationError::SemanticFactLimitExceeded { .. } => {
                capacity(format!("M26 materialization failed: {error}"))
            }
            _ => validation(format!("M26 materialization failed: {error}")),
        })?;
        let pinned = Arc::new(pinned);
        let record = {
            let inputs = GenerationRecordInputs {
                pinned: pinned.clone(),
                tenant: tenant.into(),
                incarnation: incarnation.into(),
                target: request.target.clone(),
                actor: actor.clone(),
                idempotency_key_hash: key_hash.clone(),
                request_digest: request_digest.clone(),
                created_at_ms: self.accepted_now(),
            };
            cpu_stage("generation-record", move || {
                build_generation_record(&inputs, derived)
            })
            .await?
        };

        let _guard = self.transition_lock.lock(tenant).await;
        let current = self
            .pin_materialization_authority_locked(
                tenant,
                incarnation,
                &request.target,
                &request.expected_promotion_head_decision_id,
            )
            .await?;
        if current.head != pinned.head
            || current.decision != pinned.decision
            || current.evidence != pinned.evidence
            || current.semantic != pinned.semantic
        {
            return Err(conflict(
                "M26 promotion or Semantic Repair authority changed while materializing",
            ));
        }
        // Another synchronous build may have crossed the unlocked CAS and
        // derivation phase with this request. Recheck the global M26
        // idempotency namespace while holding the final write lock so one
        // key cannot authorize two natural generations and identical races
        // converge on the first immutable record. The same summaries count
        // capacity below, under the same lock.
        let summaries = self
            .generation_summaries_locked(tenant, incarnation)
            .await?;
        if let Some(existing) = self
            .generation_by_idempotency_locked(tenant, &summaries, &key_hash)
            .await?
        {
            self.validate_stored_semantic_repair_generation(&existing, tenant, incarnation)
                .await?;
            if existing.created_by == actor && existing.request_digest == request_digest {
                self.record_m26_generation(true);
                return Ok(MaterializationMutation {
                    record: existing,
                    replayed: true,
                });
            }
            return Err(conflict(
                "M26 generation Idempotency-Key already names another request or actor",
            ));
        }
        if let Some(existing) = self
            .get_authority_raw::<SemanticRepairGenerationRecord>(
                tenant,
                SEMANTIC_REPAIR_GENERATIONS_COLLECTION,
                &record.key,
            )
            .await?
        {
            self.validate_stored_semantic_repair_generation(&existing, tenant, incarnation)
                .await?;
            // A rebuild under a new key (a retry after a lost response, or
            // a second promoter) carries new per-request fields; the stored
            // generation answers it when the content is the same.
            if existing.same_generation_as(&record) {
                self.record_m26_generation(true);
                return Ok(MaterializationMutation {
                    record: existing,
                    replayed: true,
                });
            }
            return Err(conflict(
                "M26 natural generation identity already has different immutable content",
            ));
        }
        self.ensure_generation_capacity_locked(&summaries, &GenerationSummary::of(&record))?;
        self.insert_immutable(
            tenant,
            SEMANTIC_REPAIR_GENERATIONS_COLLECTION,
            &record.key,
            &record,
        )
        .await?;
        self.record_m26_generation(false);
        Ok(MaterializationMutation {
            record,
            replayed: false,
        })
    }
}
