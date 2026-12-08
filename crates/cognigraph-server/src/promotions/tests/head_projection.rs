//! Promotion records read through their field projections are the records
//! that were stored: every stored field is projected, so a projected head,
//! decision or evidence bundle validates like the full record.

use super::read_cost::{promoted, stable};
use super::*;

/// Every field of every stored evidence, decision and head record (as the
/// record type writes it, not the fields the store adds) is in its
/// collection's projection list.
#[test]
fn every_stored_promotion_field_is_projected() {
    fn own_fields<T: serde::de::DeserializeOwned + Serialize>(stored: &Value) -> Vec<String> {
        let record: T = serde_json::from_value(stored.clone()).unwrap();
        let value = serde_json::to_value(record).unwrap();
        value.as_object().unwrap().keys().cloned().collect()
    }
    lifecycle(|| async {
        let (_state, manager, _) = promoted("projection-fields").await;
        for collection in [EVIDENCE_COLLECTION, DECISIONS_COLLECTION, HEADS_COLLECTION] {
            let projected = promotion_record_fields(collection).unwrap();
            let stored = manager
                .backend
                .list_documents(collection, None, None)
                .await
                .unwrap();
            assert!(
                !stored.is_empty(),
                "{collection} holds the fixture's records"
            );
            for record in &stored {
                let fields = match collection {
                    EVIDENCE_COLLECTION => own_fields::<PromotionEvidence>(record),
                    DECISIONS_COLLECTION => own_fields::<PromotionDecision>(record),
                    _ => own_fields::<PromotionHead>(record),
                };
                for field in fields {
                    assert!(
                        projected.contains(&field),
                        "{collection}: stored field `{field}` is not projected"
                    );
                }
            }
        }
    });
}

/// A head selected by an unsigned decision is a valid head: status reports
/// the tenant healthy, and snapshot import keeps the head instead of
/// deleting and rewriting it.
#[test]
fn an_unsigned_head_is_valid_through_its_projection() {
    lifecycle(|| async {
        let (_state, manager, _) = promoted("unsigned-head").await;
        let head = manager
            .current(TENANT, INCARNATION, &stable())
            .await
            .unwrap()
            .expect("the fixture promoted a head");
        assert!(head.unsigned_legacy, "the fixture's promotion is unsigned");
        // A live check imports this store into a real server
        // (`COGNIGRAPH_ALLOW_LEGACY_PROMOTION_IMPORT=true`).
        if let Some(export_root) = std::env::var_os("COGNIGRAPH_PROMOTION_LIVE_FIXTURE_DIR") {
            let export_root = std::path::PathBuf::from(export_root);
            std::fs::create_dir_all(&export_root).unwrap();
            let snapshot = manager.backend.export_snapshot().await.unwrap();
            std::fs::write(
                export_root.join("snapshot.json"),
                serde_json::to_vec(&snapshot).unwrap(),
            )
            .unwrap();
        }

        let status = manager.operator_status(TENANT, INCARNATION).await.unwrap();
        assert_eq!(status["healthy"], json!(true), "{status}");
        assert_eq!(status["health_error"], Value::Null, "{status}");

        let repairs = manager.metrics.repairs.load(Ordering::Relaxed);
        let snapshot = manager.backend.export_snapshot().await.unwrap();
        manager
            .import_snapshot(TENANT, INCARNATION, snapshot)
            .await
            .unwrap();
        assert_eq!(
            manager.metrics.repairs.load(Ordering::Relaxed),
            repairs,
            "import repaired a valid head"
        );
        assert_eq!(
            manager
                .current(TENANT, INCARNATION, &stable())
                .await
                .unwrap(),
            Some(head)
        );
    });
}
