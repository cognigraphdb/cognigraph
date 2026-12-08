//! Evidence read time at a small and a large derived fact count: in the
//! process that registered the evidence, and the first and a repeated read
//! in a process restarted on the same store. A timing run, not a check:
//!
//! ```text
//! cargo test --release -p cognigraph-server --features enterprise --bins \
//!     evidence_read_time -- --ignored --nocapture
//! ```

use std::time::{Duration, Instant};

use super::*;

const READS: usize = 5;

#[test]
#[ignore = "timing run; prints its measurements"]
fn evidence_read_time() {
    for chunks in [1_u32, 10_000] {
        lifecycle(move || measure(chunks));
    }
}

async fn measure(chunks: u32) {
    let cas_root = TestArtifactCasRoot::new();
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    raw.ensure_collection("facts", CollectionType::Edge)
        .await
        .unwrap();
    let mut state = AppState::new_shared(raw.clone());
    let cas = Arc::new(LocalArtifactCas::open(&cas_root.0, 1_u64 << 30).unwrap());
    state.artifact_cas = Some(cas.clone());
    let executable = current_executable_digest().await.unwrap();
    state.artifact_executable_digest = Some(executable.clone());
    let (binding, promoter, root) = governed_policy_binding(&state).await;
    let attestor = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "read-time-attestor-principal",
        "read-time-attestor-user",
    )
    .await;
    let variant = ReproducibleContextVariant::Repeated { chunks };
    let context = |label: &'static str, shared: Option<ArtifactAttestationSet>| {
        let (state, cas_root, attestor, binding) = (&state, &cas_root.0, &attestor, &binding);
        async move {
            stored_reproducible_context_variant(
                state,
                cas_root,
                attestor,
                label,
                binding,
                shared.as_ref(),
                false,
                false,
                false,
                variant,
            )
            .await
        }
    };
    let baseline = context("read-time-baseline", None).await;
    let candidate = context(
        "read-time-candidate",
        baseline.artifact_attestations.clone(),
    )
    .await;
    let baseline_original =
        submit_evaluation(&state, "rt-baseline-original", baseline.clone()).await;
    let baseline_replay = submit_evaluation(&state, "rt-baseline-replay", baseline).await;
    let candidate_original =
        submit_evaluation(&state, "rt-candidate-original", candidate.clone()).await;
    let candidate_replay = submit_evaluation(&state, "rt-candidate-replay", candidate).await;
    let job = state
        .jobs
        .get(TENANT, INCARNATION, &candidate_original)
        .await
        .unwrap();
    let receipt: crate::artifact_consumption::ArtifactConsumptionReceipt =
        serde_json::from_value(job.header.result.unwrap()["artifact_consumption"].clone()).unwrap();
    let facts = receipt.derivation.unwrap().fact_count;
    assert_eq!(facts, u64::from(chunks));
    let evidence = state
        .promotions
        .register_evidence(
            TENANT,
            INCARNATION,
            promoter_actor(&promoter),
            "rt-evidence",
            RegisterEvidenceRequest {
                candidate_original_job_id: candidate_original,
                candidate_replay_job_id: candidate_replay,
                baseline_original_job_id: baseline_original,
                baseline_replay_job_id: baseline_replay,
                expected_head_decision_id: None,
            },
        )
        .await
        .unwrap()
        .record;
    let stored_bytes = serde_json::to_vec(&evidence).unwrap().len();

    let read = |state: &AppState| {
        let manager = state.promotions.clone();
        let id = evidence.id.clone();
        async move {
            let started = Instant::now();
            manager
                .get_evidence(TENANT, INCARNATION, &id)
                .await
                .unwrap();
            started.elapsed()
        }
    };
    let restart = || {
        let mut state = AppState::new_shared(raw.clone());
        state
            .promotions
            .configure_governance_root(Some(&root.public_key))
            .unwrap();
        state.artifact_cas = Some(cas.clone());
        state.artifact_executable_digest = Some(executable.clone());
        state
    };

    let mut here = Vec::new();
    for _ in 0..READS {
        here.push(read(&state).await);
    }
    let mut first = Vec::new();
    let mut again = Vec::new();
    for _ in 0..READS {
        let other = restart();
        first.push(read(&other).await);
        again.push(read(&other).await);
    }
    println!(
        "evidence read, {facts} derived facts per receipt, {stored_bytes} stored bytes: \
         registering process median {:?}; restarted process first read median {:?}, \
         repeated read median {:?} ({READS} reads each)",
        median(here),
        median(first),
        median(again),
    );
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    times[times.len() / 2]
}
