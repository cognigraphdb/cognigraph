//! Verified evaluation runs its CPU stages off the async workers: a pause or
//! cancellation is observed within one poll while a stage is still running,
//! the receipt is built after the authority lock is released, and each
//! verified artifact is canonicalised once.

use super::verified_reads::passes;
use super::*;
use crate::artifact_consumption::probe;

/// A state with a local CAS and a stored M23 context: raw documents
/// prepared into the corpus, then the graph derived from it.
async fn m23_evaluation(name: &str) -> (AppState, TestArtifactCasRoot, PromotionContext) {
    let cas_root = TestArtifactCasRoot::new();
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    let mut state = AppState::new_shared(raw);
    state.artifact_cas = Some(Arc::new(
        LocalArtifactCas::open(&cas_root.0, 1_u64 << 30).unwrap(),
    ));
    state.artifact_executable_digest = Some(current_executable_digest().await.unwrap());
    let (policy_binding, _promoter, root) = governed_policy_binding(&state).await;
    let attestor = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        &format!("{name}-attestor-principal"),
        &format!("{name}-attestor-user"),
    )
    .await;
    let context = stored_reproducible_context_variant(
        &state,
        &cas_root.0,
        &attestor,
        name,
        &policy_binding,
        None,
        false,
        true,
        false,
        ReproducibleContextVariant::NegatedHeading { line_aware: true },
    )
    .await;
    (state, cas_root, context)
}

async fn submit(state: &AppState, key: &str, context: &PromotionContext) -> String {
    state
        .jobs
        .submit(
            state.clone(),
            TENANT.into(),
            INCARNATION.into(),
            JobActor::request(None),
            key,
            JobKind::ConstructEvaluate,
            json!({
                "space_type": SPACE,
                "eval": eval_spec(),
                "promotion_context": context,
            }),
        )
        .await
        .unwrap()
        .job
        .header
        .id
}

#[test]
fn a_pause_is_observed_while_a_cpu_stage_runs() {
    lifecycle(pause_flow);
}

async fn pause_flow() {
    let (state, _cas, context) = m23_evaluation("off-runtime-pause").await;
    let stage = probe::install("oracle", Duration::from_secs(4));
    let id = submit(&state, "off-runtime-pause", &context).await;
    let started = stage.wait_started().await;
    state.jobs.pause_tenant(TENANT).await;
    let observed = started.elapsed();
    probe::clear();
    assert!(
        observed < Duration::from_millis(2_500),
        "the pause was observed {observed:?} after a 4 s CPU stage started"
    );
    let parked = state.jobs.get(TENANT, INCARNATION, &id).await.unwrap();
    assert_eq!(parked.status, JobStatus::Queued);

    state
        .jobs
        .resume_and_recover(state.clone(), TENANT.into(), INCARNATION.into())
        .await
        .unwrap();
    let finished = wait_terminal(&state, &id).await;
    assert_eq!(
        finished.status,
        JobStatus::Succeeded,
        "{:?}",
        finished.error
    );
}

#[test]
fn the_receipt_is_built_after_the_authority_lock_is_released() {
    lifecycle(lock_flow);
}

async fn lock_flow() {
    let (state, _cas, context) = m23_evaluation("off-runtime-lock").await;
    let stage = probe::install("receipt", Duration::from_secs(3));
    let id = submit(&state, "off-runtime-lock", &context).await;
    let started = stage.wait_started().await;
    let guard = state.promotions.transition_lock.lock(TENANT).await;
    let waited = started.elapsed();
    drop(guard);
    probe::clear();
    assert!(
        waited < Duration::from_millis(1_500),
        "authority mutations waited {waited:?} for a 3 s receipt build"
    );
    let finished = wait_terminal(&state, &id).await;
    assert_eq!(
        finished.status,
        JobStatus::Succeeded,
        "{:?}",
        finished.error
    );
}

#[test]
fn an_evaluation_canonicalises_each_verified_artifact_once() {
    lifecycle(passes_flow);
}

async fn passes_flow() {
    let (state, _cas, context) = m23_evaluation("off-runtime-passes").await;
    let (_, spent) = passes(submit_evaluation(&state, "off-runtime-passes", context)).await;
    println!("canonical passes for one M23 evaluation job: {spent}");
    assert!(spent <= EVALUATION_PASSES, "{spent} canonical passes");
}

/// Canonical passes for one M23 evaluation job, from submission to its
/// stored result.
const EVALUATION_PASSES: u64 = 131;
