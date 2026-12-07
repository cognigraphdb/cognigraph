//! Consume.

use super::*;

impl PromotionManager {
    /// Verify and consume the exact five M20 manifests selected by an M21
    /// context. Signed locations and logical paths never become filesystem
    /// inputs: the local CAS receives only tenant scope, digest, and length.
    pub(crate) async fn consume_verified_evaluation_inputs(
        &self,
        cas: &LocalArtifactCas,
        pinned_executable_digest: &str,
        job: &ConsumptionJobBinding<'_>,
        resolved_eval_spec: &EvalSpec,
        context: &PromotionContext,
    ) -> Result<ConsumedEvaluationOutcome, CogniGraphError> {
        let plan = context
            .consumption_plan
            .as_ref()
            .ok_or_else(|| validation("M21 evaluation requires an artifact consumption plan"))?;
        plan.validate()?;
        let set = context.artifact_attestations.as_ref().ok_or_else(|| {
            validation("M21 evaluation requires all five artifact attestation bindings")
        })?;
        let started_at_ms = self.accepted_now();
        let active = self
            .active_artifact_attestations(
                job.tenant,
                job.tenant_incarnation,
                context,
                set,
                started_at_ms,
            )
            .await?;
        validate_manifest_contracts(&active, plan)?;

        validate_digest("pinned_executable_digest", pinned_executable_digest)?;
        if context.reproducibility.executable_digest != pinned_executable_digest {
            return Err(validation(
                "startup-pinned server executable-path digest does not match the M21 reproducibility digest",
            ));
        }

        let mut budget = cas.begin_evaluation(job.tenant, job.tenant_incarnation)?;
        let entry_count = [
            active.corpus.manifest.entry_count,
            active.graph.manifest.entry_count,
            active.oracle.manifest.entry_count,
            active.scorer.manifest.entry_count,
            active.verifier.manifest.entry_count,
        ]
        .into_iter()
        .try_fold(0_u64, |total, count| total.checked_add(count))
        .ok_or_else(|| validation("artifact manifest entry accounting overflowed"))?;
        if entry_count > MAX_EVALUATION_MANIFEST_ENTRIES {
            return Err(CogniGraphError::CapacityExceeded(format!(
                "M21 evaluation names {entry_count} manifest entries, exceeding the {MAX_EVALUATION_MANIFEST_ENTRIES} entry limit"
            )));
        }
        let mut verified_blobs = HashMap::new();
        let derivation_plan = plan.derivation.as_deref();
        let preparation_plan = plan.preparation.as_deref();
        let corpus_retain = if let Some(preparation) = preparation_plan {
            vec![
                (
                    CORPUS_ENTRYPOINT,
                    preparation.prepared_corpus_retention_bytes,
                ),
                (DOCUMENTS_ENTRYPOINT, preparation.documents_retention_bytes),
            ]
        } else {
            derivation_plan
                .map(|derivation| vec![(CORPUS_ENTRYPOINT, derivation.corpus_retention_bytes)])
                .unwrap_or_default()
        };
        let graph_retain = if let Some(derivation) = derivation_plan {
            vec![
                (GRAPH_ENTRYPOINT, derivation.graph_retention_bytes),
                (CANDIDATE_ENTRYPOINT, derivation.candidate_retention_bytes),
            ]
        } else {
            vec![(GRAPH_ENTRYPOINT, MAX_GRAPH_ARTIFACT_BYTES)]
        };
        let mut corpus = consume_manifest(
            cas,
            &mut budget,
            &mut verified_blobs,
            &active.corpus,
            &plan.corpus,
            ArtifactConsumptionPurpose::CorpusProvenance,
            &corpus_retain,
        )
        .await?;
        let mut graph = consume_manifest(
            cas,
            &mut budget,
            &mut verified_blobs,
            &active.graph,
            &plan.graph,
            ArtifactConsumptionPurpose::EvaluatedGraph,
            &graph_retain,
        )
        .await?;
        let mut oracle = consume_manifest(
            cas,
            &mut budget,
            &mut verified_blobs,
            &active.oracle,
            &plan.oracle,
            ArtifactConsumptionPurpose::PromotionOracle,
            &[(ORACLE_ENTRYPOINT, MAX_ORACLE_ARTIFACT_BYTES)],
        )
        .await?;
        let mut scorer = consume_manifest(
            cas,
            &mut budget,
            &mut verified_blobs,
            &active.scorer,
            &plan.scorer,
            ArtifactConsumptionPurpose::ScorerExecutable,
            &[],
        )
        .await?;
        let mut verifier = consume_manifest(
            cas,
            &mut budget,
            &mut verified_blobs,
            &active.verifier,
            &plan.verifier,
            ArtifactConsumptionPurpose::VerifierExecutable,
            &[],
        )
        .await?;

        drop(verified_blobs);

        // Everything below is CPU work over the verified bytes, on the
        // blocking pool one stage at a time, or a cooperative derivation.
        let active = Arc::new(active);
        let context_shared = Arc::new(context.clone());
        let plan_shared = Arc::new(ArtifactConsumptionPlan::clone(plan));
        let [corpus_set, graph_set, oracle_set, scorer_set, verifier_set] = {
            let active = active.clone();
            cpu_stage("manifests", move || {
                Ok([
                    canonical_digest(&active.corpus.manifest.entries)?,
                    canonical_digest(&active.graph.manifest.entries)?,
                    canonical_digest(&active.oracle.manifest.entries)?,
                    canonical_digest(&active.scorer.manifest.entries)?,
                    canonical_digest(&active.verifier.manifest.entries)?,
                ])
            })
            .await?
        };
        corpus.receipt.verified_blob_set_digest = corpus_set;
        graph.receipt.verified_blob_set_digest = graph_set;
        oracle.receipt.verified_blob_set_digest = oracle_set;
        scorer.receipt.verified_blob_set_digest = scorer_set;
        verifier.receipt.verified_blob_set_digest = verifier_set;

        let oracle_bytes = oracle.retained(ORACLE_ENTRYPOINT)?;
        let (oracle_artifact, oracle_semantic_digest) = {
            let (bytes, context, active) =
                (oracle_bytes.clone(), context_shared.clone(), active.clone());
            let eval = resolved_eval_spec.clone();
            cpu_stage("oracle", move || {
                let oracle_artifact: PromotionOracleArtifact = serde_json::from_slice(&bytes)
                    .map_err(|error| {
                        validation(format!("invalid verified oracle artifact JSON: {error}"))
                    })?;
                oracle_artifact.validate(&context, &active.corpus.manifest_digest, &eval)?;
                let digest = canonical_digest(&oracle_artifact)?;
                Ok((oracle_artifact, digest))
            })
            .await?
        };
        oracle.receipt.semantic_digest = oracle_semantic_digest;

        let (facts, derivation) = if plan.derivation.is_some() {
            let inputs = DerivationInputs {
                context: context_shared.clone(),
                active: active.clone(),
                plan: plan_shared.clone(),
                corpus: corpus.retained(CORPUS_ENTRYPOINT)?,
                documents: if plan.preparation.is_some() {
                    Some(corpus.retained(DOCUMENTS_ENTRYPOINT)?)
                } else {
                    None
                },
                candidate: graph.retained(CANDIDATE_ENTRYPOINT)?,
                graph: graph.retained(GRAPH_ENTRYPOINT)?,
                oracle: oracle_bytes,
            };
            let verified = derive_verified_graph(inputs).await?;
            corpus.receipt.semantic_digest = verified.corpus_semantic_digest;
            graph.receipt.semantic_digest = verified.graph_semantic_digest;
            (verified.facts, Some(verified.receipt))
        } else {
            let (bytes, context, active) = (
                graph.retained(GRAPH_ENTRYPOINT)?,
                context_shared.clone(),
                active.clone(),
            );
            let (facts, digest) = cpu_stage("graph", move || {
                let graph_artifact: EvaluationGraphArtifact = serde_json::from_slice(&bytes)
                    .map_err(|error| {
                        validation(format!("invalid verified graph artifact JSON: {error}"))
                    })?;
                graph_artifact.validate(&context, &active.corpus.manifest_digest)?;
                let digest = canonical_digest(&graph_artifact)?;
                Ok((graph_artifact.scoring_facts(), digest))
            })
            .await?;
            graph.receipt.semantic_digest = digest;
            (facts, None)
        };

        let scorer_entry = active
            .scorer
            .manifest
            .entries
            .first()
            .expect("manifest contract requires one scorer entry");
        let verifier_entry = active
            .verifier
            .manifest
            .entries
            .first()
            .expect("manifest contract requires one verifier entry");
        if scorer_entry.blob_digest != pinned_executable_digest
            || verifier_entry.blob_digest != pinned_executable_digest
        {
            return Err(validation(
                "verified scorer and verifier bytes must match the startup-pinned server executable-path digest",
            ));
        }
        scorer.receipt.semantic_digest = pinned_executable_digest.into();
        verifier.receipt.semantic_digest = pinned_executable_digest.into();

        let (result, evaluation_result_digest) = cpu_stage("evaluation", move || {
            let outcome = evaluate_facts(
                &oracle_artifact.eval_spec.space_id,
                &oracle_artifact.eval_spec,
                &facts,
            );
            let result = evaluation_result_value(&outcome);
            let digest = canonical_digest(&result)?;
            Ok((result, digest))
        })
        .await?;

        // A revocation that lands while bytes are being consumed blocks this
        // execution, including the in-process scoring step. A later revocation
        // preserves the historical receipt but prevents fresh use.
        // Key revocation and every other authority mutation use this same
        // transition lock. It is held across the final active read and the
        // receipt cutoff, so a revocation cannot commit between them, and
        // released before the receipt is built.
        let completed_at_ms = {
            let _authority_guard = self.transition_lock.lock(job.tenant).await;
            let completed_at_ms = self.accepted_now();
            let final_active = self
                .active_artifact_attestations(
                    job.tenant,
                    job.tenant_incarnation,
                    context,
                    set,
                    completed_at_ms,
                )
                .await?;
            ensure_same_active_bindings(&active, &final_active)?;
            completed_at_ms
        };

        let receipt = ArtifactConsumptionReceipt {
            schema_version: if plan.preparation.is_some() {
                M23_CONSUMPTION_RECEIPT_SCHEMA_VERSION
            } else if derivation.is_some() {
                M22_CONSUMPTION_RECEIPT_SCHEMA_VERSION
            } else {
                M21_CONSUMPTION_RECEIPT_SCHEMA_VERSION
            },
            digest_algorithm: DIGEST_ALGORITHM.into(),
            resolver: LOCAL_CAS_RESOLVER.into(),
            tenant: job.tenant.into(),
            tenant_incarnation: job.tenant_incarnation.into(),
            job_id: job.job_id.into(),
            attempt: job.attempt,
            recoveries: job.recoveries,
            input_digest: job.input_digest.into(),
            execution_payload_digest: job.execution_payload_digest.into(),
            eval_spec_digest: job.eval_spec_digest.into(),
            evaluation_result_digest,
            plan_digest: plan.plan_digest.clone(),
            context_digest: context.digest()?,
            artifact_set_digest: set.set_digest.clone(),
            corpus: corpus.receipt,
            graph: graph.receipt,
            oracle: oracle.receipt,
            scorer: scorer.receipt,
            verifier: verifier.receipt,
            derivation,
            started_at_ms,
            completed_at_ms,
            material_digest: String::new(),
            receipt_digest: String::new(),
        };
        receipt.validate_job_binding(job)?;
        let (result, receipt) = cpu_stage("receipt", move || {
            let mut receipt = receipt;
            receipt.material_digest = receipt.expected_material_digest()?;
            receipt.receipt_digest = record_digest(&receipt, "receipt_digest")?;
            receipt.validate(&context_shared)?;
            receipt.validate_evaluation_result(&result)?;
            Ok((result, receipt))
        })
        .await?;

        Ok(ConsumedEvaluationOutcome { result, receipt })
    }
}

/// Reproduce the attested graph: prepare the raw documents (M23), resolve
/// the construction over the corpus and derive its facts. Preparation and
/// derivation are cooperative; the checks around them are CPU stages.
async fn derive_verified_graph(
    inputs: DerivationInputs,
) -> Result<VerifiedDerivation, CogniGraphError> {
    let derivation_plan = inputs.derivation_plan()?.clone();
    let loaded = {
        let inputs = inputs.clone();
        cpu_stage("corpus", move || load_corpus(&inputs)).await?
    };
    let (corpus, preparation) = match (loaded.documents, inputs.plan.preparation.as_deref()) {
        (Some((decoded, documents_semantic_digest)), Some(preparation_plan)) => {
            let prepared = prepare_documents(
                &decoded.documents,
                PreparationOptions {
                    max_document_count: preparation_plan.max_documents as usize,
                    max_document_bytes: preparation_plan.max_raw_document_bytes as usize,
                    max_total_document_bytes: preparation_plan.max_total_raw_document_bytes
                        as usize,
                    max_normalized_document_bytes: preparation_plan.max_normalized_document_bytes
                        as usize,
                    max_total_normalized_bytes: preparation_plan.max_total_normalized_bytes
                        as usize,
                    max_chunk_bytes: preparation_plan.max_chunk_bytes as usize,
                    max_chunk_count: preparation_plan.max_chunks as usize,
                    max_total_prepared_bytes: preparation_plan.max_total_prepared_text_bytes
                        as usize,
                    yield_every_documents: preparation_plan.yield_every_documents as usize,
                    revision: preparation_plan.revision(),
                },
            )
            .await
            .map_err(|error| validation(format!("M23 corpus preparation failed: {error}")))?;
            drop(decoded);
            let inputs = inputs.clone();
            let claimed = loaded.claimed;
            let (corpus, receipt) = cpu_stage("preparation", move || {
                reproduce_corpus(&inputs, claimed, prepared, documents_semantic_digest)
            })
            .await?;
            (corpus, Some(receipt))
        }
        _ => (loaded.claimed, None),
    };
    let resolved = {
        let inputs = inputs.clone();
        cpu_stage("construction", move || {
            resolve_construction(&inputs, corpus)
        })
        .await?
    };
    let rows = cognigraph_construct::derive_fact_rows(
        &resolved.chunks,
        &resolved.effective,
        &resolved.vetoes,
        cognigraph_construct::DerivationOptions {
            max_fact_count: derivation_plan.max_derived_facts as usize,
            yield_every_chunks: 1,
            grounding: derivation_plan.grounding_revision(),
        },
    )
    .await
    .map_err(|error| validation(format!("M22 graph derivation failed: {error}")))?;
    cpu_stage("derivation", move || {
        bind_derivation(&inputs, resolved, rows, preparation)
    })
    .await
}
