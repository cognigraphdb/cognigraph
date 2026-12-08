//! Heap profile of one verified evaluation of the largest accepted corpus:
//! the live and peak heap bytes above the level before the job, in windows
//! between the CPU stages of verified consumption. A profiling run, not a
//! check:
//!
//! ```text
//! cargo test --release -p cognigraph-server --features enterprise --bins \
//!     evaluation_memory_profile -- --ignored --nocapture --test-threads=1
//! ```

use super::*;
use crate::alloc_probe;

const CHUNKS: u32 = 100_000;
const MIB: f64 = 1024.0 * 1024.0;

#[test]
#[ignore = "profiling run; prints its measurements"]
fn evaluation_memory_profile() {
    lifecycle(profile);
}

async fn profile() {
    let cas_root = TestArtifactCasRoot::new();
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    raw.ensure_collection("facts", CollectionType::Edge)
        .await
        .unwrap();
    let mut state = AppState::new_shared(raw);
    state.artifact_cas = Some(Arc::new(
        LocalArtifactCas::open(&cas_root.0, 1_u64 << 30).unwrap(),
    ));
    state.artifact_executable_digest = Some(current_executable_digest().await.unwrap());
    let (binding, _promoter, root) = governed_policy_binding(&state).await;
    let attestor = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "profile-attestor-principal",
        "profile-attestor-user",
    )
    .await;
    let context = stored_reproducible_context_variant(
        &state,
        &cas_root.0,
        &attestor,
        "memory-profile",
        &binding,
        None,
        false,
        false,
        false,
        ReproducibleContextVariant::Repeated { chunks: CHUNKS },
    )
    .await;

    let baseline = alloc_probe::live();
    alloc_probe::start();
    let job = submit_evaluation(&state, "memory-profile", context).await;
    alloc_probe::mark("after the job");
    let windows = alloc_probe::stop();
    let finished = state.jobs.get(TENANT, INCARNATION, &job).await.unwrap();
    let receipt: crate::artifact_consumption::ArtifactConsumptionReceipt =
        serde_json::from_value(finished.header.result.unwrap()["artifact_consumption"].clone())
            .unwrap();
    assert_eq!(receipt.derivation.unwrap().fact_count, u64::from(CHUNKS));

    let above = |bytes: usize| (bytes as f64 - baseline as f64) / MIB;
    println!(
        "{CHUNKS} chunks; heap before the job {:.1} MiB",
        baseline as f64 / MIB
    );
    println!("{:<28} {:>12} {:>12}", "window", "peak MiB", "end MiB");
    for window in &windows {
        println!(
            "{:<28} {:>12.1} {:>12.1}",
            window.label,
            above(window.peak),
            above(window.live)
        );
    }
    let peak = windows.iter().map(|window| window.peak).max().unwrap();
    println!(
        "highest above the level before the job: {:.1} MiB",
        above(peak)
    );
}
