//! Line-aware preparer and deriver revisions: each consumption-plan generation
//! admits exactly its pinned version 1 plan and its pinned line-aware plan,
//! and preparer version 2 reproduces a hand-authored golden vector.

use super::*;

fn golden(path_contents: &str) -> (Vec<u8>, Vec<u8>, serde_json::Value) {
    let fixture: serde_json::Value = serde_json::from_str(path_contents).unwrap();
    let decode = |field: &str| {
        let encoded = fixture[field].as_str().unwrap();
        let bytes = URL_SAFE_NO_PAD.decode(encoded).unwrap();
        assert_eq!(URL_SAFE_NO_PAD.encode(&bytes), encoded);
        let digest_field = field.replace("_base64url", "_digest");
        assert_eq!(
            digest_bytes(&bytes),
            fixture[digest_field].as_str().unwrap()
        );
        bytes
    };
    (
        decode("documents_json_base64url"),
        decode("corpus_json_base64url"),
        fixture,
    )
}

async fn prepare_under(
    plan: &RawCorpusPreparationPlan,
    documents: &RawDocumentSetArtifact,
) -> Vec<cognigraph_construct::PreparedChunkRow> {
    let raw = documents
        .documents
        .iter()
        .map(|document| RawDocumentBytes {
            id: document.id.clone(),
            title: document.title.clone(),
            bytes: decode_raw_document_bytes(document).unwrap(),
        })
        .collect::<Vec<_>>();
    prepare_documents(
        &raw,
        PreparationOptions {
            max_document_count: plan.max_documents as usize,
            max_document_bytes: plan.max_raw_document_bytes as usize,
            max_total_document_bytes: plan.max_total_raw_document_bytes as usize,
            max_normalized_document_bytes: plan.max_normalized_document_bytes as usize,
            max_total_normalized_bytes: plan.max_total_normalized_bytes as usize,
            max_chunk_bytes: plan.max_chunk_bytes as usize,
            max_chunk_count: plan.max_chunks as usize,
            max_total_prepared_bytes: plan.max_total_prepared_text_bytes as usize,
            yield_every_documents: plan.yield_every_documents as usize,
            revision: plan.revision(),
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn preparer_version_two_reproduces_its_hand_authored_golden_corpus() {
    let (documents_bytes, corpus_bytes, fixture) = golden(include_str!(
        "../../../../../fixtures/m23/preparation-line-aware-golden.json"
    ));
    assert_eq!(fixture["preparer_version"], json!("2"));
    let documents: RawDocumentSetArtifact = serde_json::from_slice(&documents_bytes).unwrap();
    let claimed: PreparedChunkCorpusArtifact = serde_json::from_slice(&corpus_bytes).unwrap();
    require_canonical_json("golden documents.json", &documents_bytes, &documents).unwrap();
    require_canonical_json("golden corpus.json", &corpus_bytes, &claimed).unwrap();
    let plan = RawCorpusPreparationPlan::supported_v2();
    assert_eq!(plan.revision(), PreparationRevision::V2);
    assert_eq!(documents.preparation_plan_digest, plan.plan_digest);
    assert_eq!(claimed.preprocessing_digest, plan.plan_digest);
    assert!(
        claimed.chunks[0]
            .text
            .contains("Meridian\n\nNot for external use\nMeridian")
    );

    let prepared = prepare_under(&plan, &documents).await;
    let reproduced = PreparedChunkCorpusArtifact {
        schema_version: 1,
        space_type: documents.space_type.clone(),
        corpus_revision_id: documents.corpus_revision_id.clone(),
        preprocessing_digest: plan.plan_digest.clone(),
        chunks: prepared
            .into_iter()
            .map(|chunk| PreparedChunkArtifact {
                id: chunk.id,
                title: chunk.title,
                text: chunk.text,
            })
            .collect(),
    };
    assert_eq!(reproduced, claimed);
    assert_eq!(
        cognigraph_governance::canonical_json_bytes(&reproduced).unwrap(),
        corpus_bytes
    );

    // The version 1 preparer joins the same document into one line, so the
    // version 2 corpus can never be passed off as version 1 output.
    let joined = prepare_under(&RawCorpusPreparationPlan::supported_v1(), &documents).await;
    assert_eq!(
        joined[0].text,
        "Suppliers: Meridian Not for external use Meridian supplies Compound X."
    );
}

#[test]
fn checked_line_aware_plans_match_the_supported_contracts() {
    let m22: ArtifactConsumptionPlan = serde_json::from_str(include_str!(
        "../../../../../docs/examples/m22-line-aware-derivation-plan.json"
    ))
    .unwrap();
    assert_eq!(m22, ArtifactConsumptionPlan::supported_v2_line_aware());
    m22.validate().unwrap();
    let m23: ArtifactConsumptionPlan = serde_json::from_str(include_str!(
        "../../../../../docs/examples/m23-line-aware-preparation-plan.json"
    ))
    .unwrap();
    assert_eq!(m23, ArtifactConsumptionPlan::supported_v3_line_aware());
    m23.validate().unwrap();

    // Version 1 plans are unchanged and still admitted.
    for plan in [
        ArtifactConsumptionPlan::supported_v2(),
        ArtifactConsumptionPlan::supported_v3(),
    ] {
        plan.validate().unwrap();
    }
    assert_ne!(
        m22.plan_digest,
        ArtifactConsumptionPlan::supported_v2().plan_digest
    );
    assert_ne!(
        m23.plan_digest,
        ArtifactConsumptionPlan::supported_v3().plan_digest
    );
    assert_eq!(
        m23.derivation.as_deref().unwrap().grounding_revision(),
        GroundingRevision::V2
    );
    assert_eq!(
        ArtifactConsumptionPlan::supported_v3()
            .derivation
            .as_deref()
            .unwrap()
            .grounding_revision(),
        GroundingRevision::V1
    );
}

fn redigest(mut plan: ArtifactConsumptionPlan) -> ArtifactConsumptionPlan {
    plan.plan_digest = record_digest(&plan, "plan_digest").unwrap();
    plan
}

#[test]
fn a_generation_three_plan_must_pair_preparer_and_deriver_of_one_revision() {
    let mut v2_preparer_v1_deriver = ArtifactConsumptionPlan::supported_v3_line_aware();
    v2_preparer_v1_deriver.derivation = Some(Box::new(CorpusGraphDerivationPlan::supported_v1()));
    let mut v1_preparer_v2_deriver = ArtifactConsumptionPlan::supported_v3();
    v1_preparer_v2_deriver.derivation = Some(Box::new(CorpusGraphDerivationPlan::supported_v2()));
    for plan in [v2_preparer_v1_deriver, v1_preparer_v2_deriver] {
        let error = redigest(plan).validate().unwrap_err().to_string();
        assert!(
            error.contains("does not match a pinned local-CAS loader"),
            "{error}"
        );
    }
}

#[test]
fn an_unpinned_revision_is_refused() {
    let mut preparation = RawCorpusPreparationPlan::supported_v2();
    preparation.preparer_version = "3".into();
    preparation.plan_digest = record_digest(&preparation, "plan_digest").unwrap();
    assert!(preparation.validate().is_err());

    let mut derivation = CorpusGraphDerivationPlan::supported_v2();
    derivation.deriver_version = "1".into();
    derivation.plan_digest = record_digest(&derivation, "plan_digest").unwrap();
    assert!(
        derivation.validate().is_err(),
        "version 1 with version 2 semantics"
    );

    assert_eq!(
        grounding_revision_for_deriver("1").unwrap(),
        GroundingRevision::V1
    );
    assert_eq!(
        grounding_revision_for_deriver("2").unwrap(),
        GroundingRevision::V2
    );
    assert!(grounding_revision_for_deriver("3").is_err());
}
