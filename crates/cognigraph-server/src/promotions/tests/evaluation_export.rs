//! Exports a large verified evaluation for a live check on a real server
//! binary: a persistent store holding the governance records, a local CAS,
//! the governance root public key and the job input, all pinned to the
//! binary named by `CG_EXPORT_EXECUTABLE`. An export, not a check:
//!
//! ```text
//! CG_EXPORT_DIR=<dir> CG_EXPORT_EXECUTABLE=<server> CG_EXPORT_CHUNKS=100000 \
//!     cargo test --release -p cognigraph-server --features enterprise --bins \
//!     evaluation_export -- --ignored --nocapture
//! ```

use super::*;

#[test]
#[ignore = "writes an export for a live check"]
fn evaluation_export() {
    lifecycle(export);
}

async fn export() {
    let directory = PathBuf::from(std::env::var("CG_EXPORT_DIR").expect("CG_EXPORT_DIR"));
    let chunks: u32 = std::env::var("CG_EXPORT_CHUNKS")
        .expect("CG_EXPORT_CHUNKS")
        .parse()
        .unwrap();
    pin_executable(PathBuf::from(
        std::env::var("CG_EXPORT_EXECUTABLE").expect("CG_EXPORT_EXECUTABLE"),
    ));
    let cas_root = directory.join("cas");
    fs::create_dir_all(cas_root.join("tenants")).unwrap();
    let raw: Arc<dyn GraphBackend> =
        Arc::new(NativeBackend::open(directory.join("store.redb")).unwrap());
    raw.ensure_collection("facts", CollectionType::Edge)
        .await
        .unwrap();
    let mut state = AppState::new_shared(raw);
    state.artifact_cas = Some(Arc::new(
        LocalArtifactCas::open(&cas_root, 1_u64 << 34).unwrap(),
    ));
    state.artifact_executable_digest = Some(current_executable_digest().await.unwrap());
    let (binding, _promoter, root) = governed_policy_binding(&state).await;
    let attestor = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "live-attestor-principal",
        "live-attestor-user",
    )
    .await;
    let context = stored_reproducible_context_variant(
        &state,
        &cas_root,
        &attestor,
        "live-evaluation",
        &binding,
        None,
        false,
        false,
        false,
        ReproducibleContextVariant::Repeated { chunks },
    )
    .await;
    let input = json!({
        "space_type": SPACE,
        "eval": eval_spec(),
        "promotion_context": context,
    });
    fs::write(
        directory.join("input.json"),
        serde_json::to_vec(&input).unwrap(),
    )
    .unwrap();
    fs::write(directory.join("root.pub"), &root.public_key).unwrap();
    println!(
        "exported {chunks} chunks to {}: input {} bytes",
        directory.display(),
        serde_json::to_vec(&input).unwrap().len()
    );
}
