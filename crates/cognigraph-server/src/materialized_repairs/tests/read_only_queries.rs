//! Reading the Semantic Repair repository of a tenant that never built or
//! deployed one answers empty and creates nothing: no collections, no index,
//! and status keeps reporting the repository as absent.

use super::*;

fn manager(backend: Arc<cognigraph_native::NativeBackend>) -> PromotionManager {
    let backend: Arc<dyn cognigraph_core::GraphBackend> = backend;
    let jobs = Arc::new(JobManager::new(backend.clone(), 1));
    PromotionManager::new(backend, jobs)
}

async fn repository_collections(backend: &dyn cognigraph_core::GraphBackend) -> Vec<String> {
    backend
        .list_collections()
        .await
        .unwrap()
        .into_iter()
        .map(|collection| collection.name)
        .filter(|name| M26_PROTECTED_COLLECTIONS.contains(&name.as_str()))
        .collect()
}

#[tokio::test]
async fn reads_of_an_absent_repository_answer_empty_and_create_nothing() {
    let backend = Arc::new(cognigraph_native::NativeBackend::new());
    let manager = manager(backend.clone());

    let (generations, cursor) =
        Box::pin(manager.list_semantic_repair_generations("tenant", "incarnation", 10, None))
            .await
            .unwrap();
    assert!(generations.is_empty());
    assert!(cursor.is_none());

    let missing = manager
        .get_semantic_repair_generation("tenant", "incarnation", &"a".repeat(64))
        .await
        .expect_err("no repository, no generation");
    assert!(
        matches!(missing, CogniGraphError::DocumentNotFound { .. }),
        "{missing}"
    );

    let head =
        Box::pin(manager.current_semantic_repair_deployment("tenant", "incarnation", "pharma"))
            .await
            .unwrap();
    assert!(head.is_none());

    assert!(
        repository_collections(&*backend).await.is_empty(),
        "a read created {:?}",
        repository_collections(&*backend).await
    );
    let status = Box::pin(manager.materialized_repair_status_locked("tenant", "incarnation"))
        .await
        .unwrap();
    assert!(!status.enabled);
}

#[tokio::test]
async fn reads_of_an_existing_repository_still_work() {
    let backend = Arc::new(cognigraph_native::NativeBackend::new());
    let manager = manager(backend.clone());
    manager
        .ensure_materialized_repair_repository("tenant")
        .await
        .unwrap();
    let (generations, _) =
        Box::pin(manager.list_semantic_repair_generations("tenant", "incarnation", 10, None))
            .await
            .unwrap();
    assert!(generations.is_empty());
    assert_eq!(repository_collections(&*backend).await.len(), 3);
}
