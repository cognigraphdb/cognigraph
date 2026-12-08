//! What the baseline must share with the selected candidate: the
//! construction inputs, not the evaluation environment.

use super::*;

fn binding(kind: ArtifactKind, label: &str) -> ArtifactAttestationBinding {
    ArtifactAttestationBinding {
        kind,
        attestation_id: format!("attestation-{label}"),
        attestation_digest: digest(&format!("attestation-{label}")),
        manifest_digest: digest(&format!("manifest-{label}")),
        subject_digest: digest(&format!("subject-{label}")),
        entry_count: 1,
        total_bytes: 64,
        attestor_registration_id: "attestor".into(),
        attestor_registration_digest: digest("attestor"),
        attestor_principal_id: "attestor-principal".into(),
        root_key_id: "root".into(),
    }
}

fn artifact_set(environment: &str) -> ArtifactAttestationSet {
    ArtifactAttestationSet {
        corpus: binding(ArtifactKind::Corpus, "corpus"),
        graph: binding(ArtifactKind::Graph, "graph"),
        oracle: binding(ArtifactKind::Oracle, &format!("oracle-{environment}")),
        scorer: binding(ArtifactKind::Scorer, &format!("scorer-{environment}")),
        verifier: binding(ArtifactKind::Verifier, &format!("verifier-{environment}")),
        set_digest: digest(&format!("set-{environment}")),
    }
}

/// The head's selected candidate: an M23 plan, so derivation and
/// preparation are present to compare.
fn selected() -> PromotionContext {
    let mut context = promotion_context("selected", &eval_spec());
    context.artifact_attestations = Some(artifact_set("v1"));
    context.consumption_plan = Some(Box::new(ArtifactConsumptionPlan::supported_v3()));
    context
}

/// The same construction evaluated by an upgraded server binary.
fn upgraded() -> PromotionContext {
    let mut context = selected();
    context.reproducibility.executable_digest = digest("server-executable-v2");
    context.reproducibility.source_commit = "upgraded-commit".into();
    context.artifact_attestations = Some(artifact_set("v2"));
    let plan = context.consumption_plan.as_mut().unwrap();
    plan.scorer_abi_digest = digest("scorer-abi-v2");
    plan.verifier_abi_digest = digest("verifier-abi-v2");
    plan.oracle.entrypoint = Some("oracle-v2.json".into());
    plan.scorer.entrypoint = Some("scorer-v2".into());
    plan.verifier.entrypoint = Some("verifier-v2".into());
    plan.plan_digest = digest("plan-v2");
    context
}

/// One edit to a baseline context.
type Change = Box<dyn FnOnce(&mut PromotionContext)>;
type BindingEdit = fn(&mut ArtifactAttestationBinding);

fn differs(change: impl FnOnce(&mut PromotionContext)) -> bool {
    let mut baseline = upgraded();
    change(&mut baseline);
    !same_construction_identity(&baseline, &selected())
}

fn plan(context: &mut PromotionContext) -> &mut ArtifactConsumptionPlan {
    context.consumption_plan.as_mut().unwrap()
}

fn attestations(context: &mut PromotionContext) -> &mut ArtifactAttestationSet {
    context.artifact_attestations.as_mut().unwrap()
}

#[test]
fn an_upgraded_evaluation_environment_keeps_the_construction_identity() {
    assert!(same_construction_identity(&upgraded(), &selected()));
    assert!(same_construction_identity(&selected(), &upgraded()));
}

#[test]
fn every_construction_input_still_separates_the_baseline() {
    let cases: Vec<(&str, Change)> = vec![
        (
            "candidate",
            Box::new(|c| c.candidate.candidate_digest = digest("other")),
        ),
        (
            "construction configuration",
            Box::new(|c| c.effective_configuration.construction_config_digest = digest("other")),
        ),
        (
            "graph revision",
            Box::new(|c| c.revisions.graph.revision_id = "other".into()),
        ),
        (
            "corpus revision",
            Box::new(|c| c.revisions.corpus.revision_id = "other".into()),
        ),
        (
            "corpus binding",
            Box::new(|c| attestations(c).corpus = binding(ArtifactKind::Corpus, "other")),
        ),
        (
            "graph binding",
            Box::new(|c| attestations(c).graph = binding(ArtifactKind::Graph, "other")),
        ),
        (
            "no attestations",
            Box::new(|c| c.artifact_attestations = None),
        ),
        ("no plan", Box::new(|c| c.consumption_plan = None)),
        ("plan generation", Box::new(|c| plan(c).schema_version += 1)),
        ("resolver", Box::new(|c| plan(c).resolver = "other".into())),
        ("loader", Box::new(|c| plan(c).loader_id = "other".into())),
        (
            "loader version",
            Box::new(|c| plan(c).loader_version = "other".into()),
        ),
        (
            "loader semantics",
            Box::new(|c| plan(c).loader_semantics_digest = digest("other")),
        ),
        (
            "corpus slot",
            Box::new(|c| plan(c).corpus.entrypoint = Some("other".into())),
        ),
        (
            "graph slot",
            Box::new(|c| plan(c).graph.entrypoint = Some("other".into())),
        ),
        (
            "derivation",
            Box::new(|c| plan(c).derivation.as_mut().unwrap().max_chunks += 1),
        ),
        (
            "preparation",
            Box::new(|c| plan(c).preparation.as_mut().unwrap().max_documents += 1),
        ),
    ];
    for (name, change) in cases {
        assert!(differs(change), "{name} must separate the baseline");
    }
}

#[test]
fn a_re_attestation_of_the_same_artifacts_keeps_the_construction_identity() {
    let mut baseline = upgraded();
    let set = attestations(&mut baseline);
    for binding in [&mut set.corpus, &mut set.graph] {
        binding.attestation_id = format!("rotated-{}", binding.attestation_id);
        binding.attestation_digest = digest("rotated-attestation");
        binding.attestor_registration_id = "rotated-attestor".into();
        binding.attestor_registration_digest = digest("rotated-attestor");
        binding.attestor_principal_id = "rotated-attestor-principal".into();
    }
    assert!(same_construction_identity(&baseline, &selected()));
}

#[test]
fn every_content_field_of_a_construction_artifact_separates_the_baseline() {
    let edits: Vec<(&str, BindingEdit)> = vec![
        ("kind", |b| b.kind = ArtifactKind::Oracle),
        ("manifest", |b| b.manifest_digest = digest("other-manifest")),
        ("subject", |b| b.subject_digest = digest("other-subject")),
        ("entry count", |b| b.entry_count += 1),
        ("total bytes", |b| b.total_bytes += 1),
    ];
    for (name, edit) in edits {
        assert!(
            differs(move |c| edit(&mut attestations(c).corpus)),
            "corpus {name} must separate the baseline"
        );
        assert!(
            differs(move |c| edit(&mut attestations(c).graph)),
            "graph {name} must separate the baseline"
        );
    }
}

#[test]
fn contexts_without_attestations_or_a_plan_compare_their_other_inputs() {
    let plain = promotion_context("selected", &eval_spec());
    assert!(plain.artifact_attestations.is_none() && plain.consumption_plan.is_none());
    assert!(same_construction_identity(&plain, &plain.clone()));
}
