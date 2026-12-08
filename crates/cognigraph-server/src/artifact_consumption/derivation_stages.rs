//! The CPU stages of a reproducible M22/M23 derivation.
//!
//! Each stage parses or rebuilds an artifact and checks it against the
//! verified bytes. A digest of bytes already proven canonical is taken from
//! those bytes: their canonical form is the bytes themselves.

use super::*;

/// What every derivation stage reads: the context, the active attestations
/// pinned at the start of the evaluation, the plan and the verified bytes.
#[derive(Clone)]
pub(super) struct DerivationInputs {
    pub(super) context: Arc<PromotionContext>,
    pub(super) active: Arc<ActiveArtifactAttestations>,
    pub(super) plan: Arc<ArtifactConsumptionPlan>,
    pub(super) corpus: SharedBytes,
    pub(super) documents: Option<SharedBytes>,
    pub(super) candidate: SharedBytes,
    pub(super) graph: SharedBytes,
    pub(super) oracle: SharedBytes,
}

impl DerivationInputs {
    pub(super) fn derivation_plan(&self) -> Result<&CorpusGraphDerivationPlan, CogniGraphError> {
        self.plan
            .derivation
            .as_deref()
            .ok_or_else(|| validation("M22 derivation requires a derivation plan"))
    }
}

/// The claimed prepared corpus and, for an M23 plan, the decoded raw
/// documents it must reproduce from.
pub(super) struct LoadedCorpus {
    pub(super) claimed: PreparedChunkCorpusArtifact,
    pub(super) documents: Option<(DecodedRawDocuments, String)>,
}

/// Parse the claimed corpus and prove its bytes canonical; for an M23 plan
/// also parse, prove and decode the raw document set.
pub(super) fn load_corpus(inputs: &DerivationInputs) -> Result<LoadedCorpus, CogniGraphError> {
    let corpus_bytes = inputs.corpus.as_slice();
    let claimed: PreparedChunkCorpusArtifact = serde_json::from_slice(corpus_bytes)
        .map_err(|error| validation(format!("invalid prepared corpus artifact JSON: {error}")))?;
    require_canonical_json("prepared corpus artifact", corpus_bytes, &claimed)?;
    let Some(preparation_plan) = inputs.plan.preparation.as_deref() else {
        claimed.validate(&inputs.context, inputs.derivation_plan()?)?;
        return Ok(LoadedCorpus {
            claimed,
            documents: None,
        });
    };
    let documents_bytes = inputs.documents.as_deref().ok_or_else(|| {
        validation("verified `documents.json` entrypoint bytes were not retained")
    })?;
    let raw_artifact: RawDocumentSetArtifact = serde_json::from_slice(documents_bytes)
        .map_err(|error| validation(format!("invalid raw document set JSON: {error}")))?;
    require_canonical_json("raw document set artifact", documents_bytes, &raw_artifact)?;
    let documents_entry = require_manifest_entry(&inputs.active.corpus, DOCUMENTS_ENTRYPOINT)?;
    let documents_semantic_digest = digest_bytes(documents_bytes);
    if documents_semantic_digest != documents_entry.blob_digest {
        return Err(validation(
            "canonical raw document set digest does not match its exact-byte content address",
        ));
    }
    let decoded = raw_artifact.decode(&inputs.context, preparation_plan)?;
    Ok(LoadedCorpus {
        claimed,
        documents: Some((decoded, documents_semantic_digest)),
    })
}

/// Rebuild the prepared corpus from the prepared documents and prove it is
/// the claimed corpus; bind the preparation into its receipt. The claimed
/// bytes are canonical, so an equal corpus has exactly those bytes.
pub(super) fn reproduce_corpus(
    inputs: &DerivationInputs,
    claimed: PreparedChunkCorpusArtifact,
    prepared: Vec<cognigraph_construct::PreparedChunkRow>,
    documents_semantic_digest: String,
) -> Result<
    (
        PreparedChunkCorpusArtifact,
        Box<RawCorpusPreparationReceipt>,
    ),
    CogniGraphError,
> {
    let preparation_plan = inputs
        .plan
        .preparation
        .as_deref()
        .ok_or_else(|| validation("M23 preparation requires a preparation plan"))?;
    let context = &inputs.context;
    let active = &inputs.active;
    let reproduced = PreparedChunkCorpusArtifact {
        schema_version: 1,
        space_type: context.target.space_type.clone(),
        corpus_revision_id: context.revisions.corpus.revision_id.clone(),
        preprocessing_digest: preparation_plan.plan_digest.clone(),
        chunks: prepared
            .into_iter()
            .map(|chunk| PreparedChunkArtifact {
                id: chunk.id,
                title: chunk.title,
                text: chunk.text,
            })
            .collect(),
    };
    reproduced.validate(context, inputs.derivation_plan()?)?;
    let corpus_entry = require_manifest_entry(&active.corpus, CORPUS_ENTRYPOINT)?;
    let reproduced_digest = digest_bytes(&inputs.corpus);
    if reproduced != claimed
        || reproduced_digest != corpus_entry.blob_digest
        || inputs.corpus.len() as u64 != corpus_entry.byte_length
    {
        return Err(validation(
            "attested prepared corpus does not exactly reproduce from the verified raw document bytes",
        ));
    }
    let documents_entry = require_manifest_entry(&active.corpus, DOCUMENTS_ENTRYPOINT)?;
    // The signed canonical documents.json content address is the durable
    // raw-document-set authority. Do not persist derived counts or
    // inventories that cannot be re-proven without the external CAS bytes
    // during offline snapshot preflight.
    let raw_document_set_digest = documents_semantic_digest.clone();
    let preparation_read_set_digest = canonical_digest(&json!({
        "corpus_manifest_digest": active.corpus.manifest_digest,
        "documents_blob_digest": documents_entry.blob_digest,
        "documents_semantic_digest": documents_semantic_digest,
        "raw_document_set_digest": raw_document_set_digest,
        "preparation_plan_digest": preparation_plan.plan_digest,
    }))?;
    let mut receipt = RawCorpusPreparationReceipt {
        schema_version: M23_PREPARATION_RECEIPT_SCHEMA_VERSION,
        preparer_id: preparation_plan.preparer_id.clone(),
        preparer_version: preparation_plan.preparer_version.clone(),
        preparer_semantics_digest: preparation_plan.preparer_semantics_digest.clone(),
        preparation_abi_digest: preparation_plan.preparation_abi_digest.clone(),
        preparation_plan_digest: preparation_plan.plan_digest.clone(),
        corpus_manifest_digest: active.corpus.manifest_digest.clone(),
        documents_blob_digest: documents_entry.blob_digest.clone(),
        documents_semantic_digest,
        raw_document_set_digest,
        prepared_corpus_blob_digest: corpus_entry.blob_digest.clone(),
        prepared_corpus_semantic_digest: reproduced_digest,
        preparation_read_set_digest,
        preparation_material_digest: String::new(),
    };
    receipt.preparation_material_digest = record_digest(&receipt, "preparation_material_digest")?;
    receipt.validate(
        context,
        preparation_plan,
        &active.corpus.manifest_digest,
        documents_entry,
        corpus_entry,
    )?;
    Ok((reproduced, Box::new(receipt)))
}

/// The construction inputs resolved from the verified candidate, and the
/// claimed graph they must reproduce.
pub(super) struct ResolvedConstruction {
    pub(super) chunks: Vec<Chunk>,
    pub(super) effective: SpaceType,
    pub(super) vetoes: Vec<VetoRule>,
    pub(super) resolved_config_digest: String,
    pub(super) corpus_semantic_digest: String,
    pub(super) candidate_semantic_digest: String,
    pub(super) claimed_graph: ReproducibleEvaluationGraphArtifact,
}

/// Prove the candidate and the claimed graph canonical and resolve the
/// construction configuration over the corpus chunks.
pub(super) fn resolve_construction(
    inputs: &DerivationInputs,
    corpus: PreparedChunkCorpusArtifact,
) -> Result<ResolvedConstruction, CogniGraphError> {
    let context = &inputs.context;
    let active = &inputs.active;
    let derivation_plan = inputs.derivation_plan()?;
    // The corpus is the claimed corpus, proven canonical, or one equal to it.
    let corpus_semantic_digest = digest_bytes(&inputs.corpus);

    let candidate_bytes = inputs.candidate.as_slice();
    let candidate_artifact: ConstructionCandidateArtifact = serde_json::from_slice(candidate_bytes)
        .map_err(|error| validation(format!("invalid construction candidate JSON: {error}")))?;
    let candidate_entry = require_manifest_entry(&active.graph, CANDIDATE_ENTRYPOINT)?;
    if candidate_entry.blob_digest != context.candidate.candidate_digest
        || candidate_entry.byte_length != context.candidate.artifact.bytes
        || context.candidate.artifact.media_type != "application/json"
    {
        return Err(validation(
            "verified construction candidate bytes do not match the M22 candidate identity",
        ));
    }
    require_canonical_json(
        "construction candidate artifact",
        candidate_bytes,
        &candidate_artifact,
    )?;
    let candidate_semantic_digest = digest_bytes(candidate_bytes);
    if candidate_semantic_digest != candidate_entry.blob_digest {
        return Err(validation(
            "canonical construction candidate digest does not match its exact-byte content address",
        ));
    }
    let chunks = corpus.into_chunks();
    let (effective, vetoes, resolved_config_digest) =
        candidate_artifact.resolve(context, derivation_plan, &chunks)?;

    let graph_bytes = inputs.graph.as_slice();
    let claimed_graph: ReproducibleEvaluationGraphArtifact = serde_json::from_slice(graph_bytes)
        .map_err(|error| {
            validation(format!("invalid reproducible graph artifact JSON: {error}"))
        })?;
    claimed_graph.validate_claim(
        context,
        &active.corpus.manifest_digest,
        &corpus_semantic_digest,
        &derivation_plan.plan_digest,
    )?;
    require_canonical_json(
        "reproducible evaluation graph artifact",
        graph_bytes,
        &claimed_graph,
    )?;
    Ok(ResolvedConstruction {
        chunks,
        effective,
        vetoes,
        resolved_config_digest,
        corpus_semantic_digest,
        candidate_semantic_digest,
        claimed_graph,
    })
}

/// The derived graph's scoring facts, its derivation receipt and the
/// semantic digests of the corpus and graph manifests.
pub(super) struct VerifiedDerivation {
    pub(super) facts: HashSet<Fact>,
    pub(super) receipt: Box<CorpusGraphDerivationReceipt>,
    pub(super) corpus_semantic_digest: String,
    pub(super) graph_semantic_digest: String,
}

/// Prove the derived facts reproduce the claimed graph and build the
/// derivation receipt. The claimed graph's bytes are canonical, so an equal
/// derived graph has exactly those bytes.
pub(super) fn bind_derivation(
    inputs: &DerivationInputs,
    resolved: ResolvedConstruction,
    rows: Vec<cognigraph_construct::DerivedFactRow>,
    preparation: Option<Box<RawCorpusPreparationReceipt>>,
) -> Result<VerifiedDerivation, CogniGraphError> {
    let context = &inputs.context;
    let active = &inputs.active;
    let derivation_plan = inputs.derivation_plan()?;
    let ResolvedConstruction {
        chunks,
        resolved_config_digest,
        corpus_semantic_digest,
        candidate_semantic_digest,
        claimed_graph,
        ..
    } = resolved;
    let derived_facts = rows
        .into_iter()
        .map(|row| VerifiedGraphFact {
            source: row.source,
            relation: row.relation,
            target: row.target,
            evidence_chunk_id: row.evidence_chunk_id,
        })
        .collect::<Vec<_>>();
    let facts_digest = canonical_digest(&derived_facts)?;
    let derived_graph = ReproducibleEvaluationGraphArtifact {
        schema_version: 1,
        space_type: context.target.space_type.clone(),
        graph_revision_id: context.revisions.graph.revision_id.clone(),
        corpus_manifest_digest: active.corpus.manifest_digest.clone(),
        corpus_semantic_digest: corpus_semantic_digest.clone(),
        candidate_digest: context.candidate.candidate_digest.clone(),
        construction_config_digest: resolved_config_digest.clone(),
        derivation_plan_digest: derivation_plan.plan_digest.clone(),
        facts_digest: facts_digest.clone(),
        facts: derived_facts,
    };
    derived_graph.validate_claim(
        context,
        &active.corpus.manifest_digest,
        &corpus_semantic_digest,
        &derivation_plan.plan_digest,
    )?;
    let derived_graph_blob_digest = digest_bytes(&inputs.graph);
    let graph_entry = require_manifest_entry(&active.graph, GRAPH_ENTRYPOINT)?;
    if derived_graph != claimed_graph || derived_graph_blob_digest != graph_entry.blob_digest {
        return Err(validation(
            "attested graph does not exactly reproduce from the verified corpus and construction candidate",
        ));
    }
    drop(claimed_graph);
    let graph_semantic_digest = derived_graph_blob_digest.clone();
    let corpus_entry = require_manifest_entry(&active.corpus, CORPUS_ENTRYPOINT)?;
    let candidate_entry = require_manifest_entry(&active.graph, CANDIDATE_ENTRYPOINT)?;
    let mut construction_read_set = json!({
        "corpus_manifest_digest": active.corpus.manifest_digest,
        "corpus_blob_digest": corpus_entry.blob_digest,
        "corpus_semantic_digest": corpus_semantic_digest,
        "candidate_blob_digest": candidate_entry.blob_digest,
        "candidate_semantic_digest": candidate_semantic_digest,
        "resolved_config_digest": resolved_config_digest,
        "derivation_plan_digest": derivation_plan.plan_digest,
    });
    if let Some(preparation) = &preparation {
        construction_read_set
            .as_object_mut()
            .expect("construction read set is an object")
            .insert(
                "preparation_material_digest".into(),
                json!(preparation.preparation_material_digest),
            );
    }
    let construction_read_set_digest = canonical_digest(&construction_read_set)?;
    let facts = derived_graph.scoring_facts();
    let fact_count = derived_graph.facts.len() as u64;
    let mut receipt = CorpusGraphDerivationReceipt {
        schema_version: if preparation.is_some() {
            M23_DERIVATION_RECEIPT_SCHEMA_VERSION
        } else {
            M22_DERIVATION_RECEIPT_SCHEMA_VERSION
        },
        deriver_id: derivation_plan.deriver_id.clone(),
        deriver_version: derivation_plan.deriver_version.clone(),
        deriver_semantics_digest: derivation_plan.deriver_semantics_digest.clone(),
        derivation_abi_digest: derivation_plan.derivation_abi_digest.clone(),
        derivation_plan_digest: derivation_plan.plan_digest.clone(),
        corpus_manifest: active.corpus.manifest.clone(),
        graph_manifest: active.graph.manifest.clone(),
        oracle_manifest: active.oracle.manifest.clone(),
        corpus_manifest_digest: active.corpus.manifest_digest.clone(),
        corpus_blob_digest: corpus_entry.blob_digest.clone(),
        corpus_semantic_digest: corpus_semantic_digest.clone(),
        chunk_count: if preparation.is_some() {
            None
        } else {
            Some(chunks.len() as u64)
        },
        preparation,
        candidate_blob_digest: candidate_entry.blob_digest.clone(),
        candidate_semantic_digest,
        resolved_config_digest,
        claimed_graph_blob_digest: graph_entry.blob_digest.clone(),
        claimed_graph_semantic_digest: graph_semantic_digest.clone(),
        derived_graph_blob_digest,
        derived_graph_semantic_digest: graph_semantic_digest.clone(),
        facts_digest,
        fact_count,
        facts: derived_graph.facts,
        oracle_json: String::from_utf8(inputs.oracle.to_vec())
            .map_err(|error| validation(format!("oracle artifact is not UTF-8: {error}")))?,
        construction_read_set_digest,
        derivation_material_digest: String::new(),
    };
    receipt.derivation_material_digest = record_digest(&receipt, "derivation_material_digest")?;
    Ok(VerifiedDerivation {
        facts,
        receipt: Box::new(receipt),
        corpus_semantic_digest,
        graph_semantic_digest,
    })
}
