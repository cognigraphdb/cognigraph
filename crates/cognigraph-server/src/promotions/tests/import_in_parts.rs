//! Import a snapshot the way `cognigraph import` sends it when its parts are
//! small: every collection that is not a control collection in parts of a
//! few documents, in snapshot order, and the control collections, which an
//! Enterprise import validates from the request body, whole in one last
//! request. Each request goes through the same governed import as a whole
//! snapshot.

use super::*;

/// Import `snapshot` into `state` in parts of at most `documents` documents
/// each, control collections last; returns the number of requests.
pub(super) async fn import_in_parts(
    state: &AppState,
    tenant: &str,
    incarnation: &str,
    snapshot: &Value,
    documents: usize,
) -> Result<usize, CogniGraphError> {
    let collections = snapshot["collections"]
        .as_object()
        .expect("a snapshot with collections");
    let mut requests = Vec::new();
    let mut last = Map::new();
    for (name, entry) in collections {
        if cognigraph_core::snapshot::imported_last(name) {
            last.insert(name.clone(), entry.clone());
            continue;
        }
        let settings: Map<String, Value> = entry
            .as_object()
            .expect("a collection object")
            .iter()
            .filter(|(field, _)| *field != "documents")
            .map(|(field, value)| (field.clone(), value.clone()))
            .collect();
        let rows: Vec<(&String, &Value)> = entry["documents"]
            .as_object()
            .expect("collection documents")
            .iter()
            .collect();
        let pieces: Vec<&[(&String, &Value)]> = if rows.is_empty() {
            vec![&[]]
        } else {
            rows.chunks(documents).collect()
        };
        for piece in pieces {
            let mut part = settings.clone();
            part.insert(
                "documents".into(),
                Value::Object(
                    piece
                        .iter()
                        .map(|(key, doc)| ((*key).clone(), (*doc).clone()))
                        .collect(),
                ),
            );
            requests.push(json!({"collections": {name.as_str(): part}}));
        }
    }
    if !last.is_empty() {
        requests.push(json!({"collections": last}));
    }
    let count = requests.len();
    for request in requests {
        state
            .promotions
            .import_snapshot(tenant, incarnation, request)
            .await?;
    }
    Ok(count)
}

/// Restore `snapshot` in parts of two documents into a fresh store and
/// check it builds what one whole import builds: the same active deployment
/// and materialized rows, a healthy status and the same export, apart from
/// the write times of the heads import rebuilds rather than restores.
pub(super) async fn assert_restores_in_parts(
    snapshot: &Value,
    root_public_key: &str,
    active: &crate::materialized_repairs::SemanticRepairDeploymentHead,
    projection: &crate::materialized_repairs::MaterializedProjection,
) {
    let fresh = || {
        let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
        let state = AppState::new_shared(raw.clone());
        state
            .promotions
            .configure_governance_root(Some(root_public_key))
            .unwrap();
        (raw, state)
    };
    let (parts_raw, parts_state) = fresh();
    let requests = import_in_parts(&parts_state, TENANT, INCARNATION, snapshot, 2)
        .await
        .unwrap();
    let split = snapshot["collections"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(name, entry)| {
            !name.starts_with('_') && entry["documents"].as_object().unwrap().len() > 2
        })
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>();
    assert!(
        split.contains(&"facts") && split.contains(&"mentions") && requests > split.len() + 1,
        "{requests} requests; split: {split:?}"
    );
    assert_eq!(
        parts_state
            .promotions
            .current_semantic_repair_deployment(TENANT, INCARNATION, SPACE)
            .await
            .unwrap()
            .as_ref(),
        Some(active)
    );
    assert_materialized_space_rows(parts_raw.as_ref(), "chunks", SPACE, &projection.chunks).await;
    assert_materialized_space_rows(parts_raw.as_ref(), "mentions", SPACE, &projection.mentions)
        .await;
    assert_materialized_space_rows(parts_raw.as_ref(), "facts", SPACE, &projection.facts).await;
    let status = parts_state
        .promotions
        .operator_status(TENANT, INCARNATION)
        .await
        .unwrap();
    assert_eq!(status["healthy"], json!(true), "{status}");

    let (whole_raw, whole_state) = fresh();
    whole_state
        .promotions
        .import_snapshot(TENANT, INCARNATION, snapshot.clone())
        .await
        .unwrap();
    let comparable = |mut export: Value| {
        for name in [
            HEADS_COLLECTION,
            SEMANTIC_REPAIR_DEPLOYMENT_HEADS_COLLECTION,
        ] {
            for doc in export["collections"][name]["documents"]
                .as_object_mut()
                .unwrap()
                .values_mut()
            {
                let doc = doc.as_object_mut().unwrap();
                doc.remove("created_at");
                doc.remove("updated_at");
            }
        }
        export
    };
    assert_eq!(
        comparable(parts_raw.export_snapshot().await.unwrap()),
        comparable(whole_raw.export_snapshot().await.unwrap())
    );
    parts_state.jobs.shutdown().await;
    whole_state.jobs.shutdown().await;
}
