//! The promotion manager's `std` locks recover after a panic poisoned them,
//! with the fences they held: the health map and the head-projection map
//! are written in one section with nothing that can panic between the two
//! steps, so a fence set before the panic still blocks mutations, status is
//! still read, and the step that lifts the fence still lifts it.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, RwLock};

use super::*;

/// Panic while holding `lock`, which poisons it.
fn poison<T>(lock: &Mutex<T>) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _held = lock.lock().unwrap();
        panic!("poison the lock");
    }));
    assert!(lock.is_poisoned());
}

/// Panic while holding `lock` for writing, which poisons it.
fn poison_for_writing<T>(lock: &RwLock<T>) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _held = lock.write().unwrap();
        panic!("poison the lock");
    }));
    assert!(lock.is_poisoned());
}

#[tokio::test]
async fn status_and_the_mutation_fence_work_after_the_promotion_locks_are_poisoned() {
    let state = AppState::new(NativeBackend::new());
    let manager = state.promotions.clone();
    manager.record_head_projection_failure(TENANT, "head-1".into(), "head not written".into());
    poison(&manager.errors);
    poison(&manager.head_projection_failures);
    poison(&manager.paused_tenants);
    poison_for_writing(&manager.governance_root);

    // The fence set before the panic still holds, and status reports it.
    assert!(manager.ensure_mutations_healthy(TENANT).is_err());
    let status = manager.operator_status(TENANT, INCARNATION).await.unwrap();
    assert_eq!(status["healthy"], false);
    assert_eq!(status["health_error"], "head not written");
    assert!(manager.ensure_tenant_active(TENANT).is_ok());
    assert_eq!(manager.governance_root_key_id(), None);

    // Writing the same head lifts it; another tenant was never fenced.
    manager.clear_head_projection_failure(TENANT, "head-1");
    assert!(manager.ensure_mutations_healthy(TENANT).is_ok());
    let status = manager.operator_status(TENANT, INCARNATION).await.unwrap();
    assert_eq!(status["healthy"], true);

    // Pausing and resuming the tenant still fence and lift.
    manager.pause_tenant(TENANT).await;
    assert!(manager.ensure_tenant_active(TENANT).is_err());
    manager.resume_tenant(TENANT);
    assert!(manager.ensure_tenant_active(TENANT).is_ok());
}
