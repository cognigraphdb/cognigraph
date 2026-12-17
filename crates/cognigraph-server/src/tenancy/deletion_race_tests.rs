//! A DELETE may finish draining after another request has already retired
//! its target. The store, users and recovery state belong to the new tenant.
use super::*;
use crate::routes::tenants::AFTER_DRAIN;
use cognigraph_auth::TENANTS_COLLECTION;
use tokio::sync::Barrier;

/// Run the intervening operations after the real handler has drained its
/// worker but before it reacquires the lock. Other requests run normally.
async fn delayed_remove(fx: &Fixture, between: impl Future<Output = ()>) -> Result<Value> {
    let gate = Arc::new(Barrier::new(2));
    let pending = AFTER_DRAIN.scope(gate.clone(), fx.remove("acme"));
    let intervene = async {
        gate.wait().await;
        between.await;
        gate.wait().await;
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(pending, intervene).0
    })
    .await
    .expect("deletion must release the lifecycle lock during the drain")
}

async fn replacement_survives(original_exists: bool) {
    let fx = fixture(if original_exists { "replaced" } else { "new" }).await;
    if original_exists {
        fx.populated("acme").await;
    }
    let mut new_id = String::new();
    let mut live = Vec::new();
    let mut moves = Vec::new();
    let result = delayed_remove(&fx, async {
        if original_exists {
            let old = fx.auth().get_tenant("acme").await.unwrap().unwrap();
            assert!(old.deleting_since.is_some());
            assert_eq!(fx.remove("acme").await.unwrap()["deleted"], true);
            new_id = old.incarnation;
        }
        fx.populated("acme").await;
        let new = fx.auth().get_tenant("acme").await.unwrap().unwrap();
        assert_ne!(new.incarnation, new_id);
        new_id = new.incarnation;
        fx.auth().pending_work_complete().await.unwrap();
        crate::tenancy::recover_at_startup(&fx.state).await.unwrap();
        assert!(
            fx.state
                .tenant_recovery
                .deferred()
                .contains(&"acme".to_string())
        );
        live = fx.live_files("acme");
        moves = fx.moves.lock().unwrap().clone();
    })
    .await;
    let current = fx
        .auth()
        .get_tenant("acme")
        .await
        .unwrap()
        .expect("replacement was removed");
    assert_eq!(current.incarnation, new_id);
    assert_eq!(current.status, TenantStatus::Active);
    assert_eq!(current.deleting_since, None);
    assert!(!fx.state.jobs.tenant_paused("acme"));
    assert!(
        fx.state
            .tenant_recovery
            .deferred()
            .contains(&"acme".to_string())
    );
    assert_eq!(fx.auth().list_users().await.unwrap().len(), 1);
    assert_eq!(fx.live_files("acme"), live);
    assert_eq!(*fx.moves.lock().unwrap(), moves);
    assert!(fx.holds_old_document("acme").await);
    assert!(
        matches!(result, Err(CogniGraphError::DocumentConflict(_))),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_delayed_duplicate_leaves_the_replacement_untouched() {
    replacement_survives(true).await;
}

#[tokio::test]
async fn a_missing_name_cannot_be_claimed_by_a_delayed_delete() {
    replacement_survives(false).await;
}

#[tokio::test]
async fn a_completed_delete_does_not_quarantine_files_placed_for_adoption() {
    let fx = fixture("completed").await;
    fx.populated("acme").await;
    let reply = delayed_remove(&fx, async {
        assert_eq!(fx.remove("acme").await.unwrap()["deleted"], true);
        let _store = NativeBackend::open(fx.dir.join("acme.redb")).unwrap();
    })
    .await
    .unwrap();
    assert_eq!(reply, json!({"deleted": false, "quarantined": []}));
    assert!(fx.dir.join("acme.redb").is_file());
    // A fresh explicit request on a still-unclaimed name heals orphan files.
    let healed = fx.remove("acme").await.unwrap();
    assert_eq!(healed["deleted"], false);
    assert!(!healed["quarantined"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_delayed_delete_requires_the_same_persisted_intent() {
    for (label, change) in [
        ("cleared", json!({"deleting_since": null})),
        ("changed", json!({"deleting_since": 1})),
        ("active", json!({"status": "active"})),
        // A replacement can itself be pending deletion in the same second.
        ("another", json!({"incarnation": "replacement"})),
    ] {
        let fx = fixture(label).await;
        fx.populated("acme").await;
        let result = delayed_remove(&fx, async {
            fx.control
                .update_document(TENANTS_COLLECTION, "acme", change)
                .await
                .unwrap();
        })
        .await;
        assert!(
            matches!(result, Err(CogniGraphError::DocumentConflict(_))),
            "{result:?}"
        );
        assert!(fx.moves.lock().unwrap().is_empty());
        assert!(fx.holds_old_document("acme").await);
    }
}

#[tokio::test]
async fn legacy_records_are_bound_to_their_creation_time() {
    let fx = fixture("legacy").await;
    fx.populated("acme").await;
    fx.control
        .update_document(
            TENANTS_COLLECTION,
            "acme",
            json!({"incarnation":"","created_at":1}),
        )
        .await
        .unwrap();
    let stale = delayed_remove(&fx, async {
        fx.control
            .update_document(TENANTS_COLLECTION, "acme", json!({"created_at":2}))
            .await
            .unwrap();
    })
    .await;
    assert!(matches!(stale, Err(CogniGraphError::DocumentConflict(_))));
    assert!(fx.holds_old_document("acme").await);
    assert_eq!(fx.remove("acme").await.unwrap()["deleted"], true);
}
