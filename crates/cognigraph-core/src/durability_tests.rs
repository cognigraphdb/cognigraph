//! The deferred-durability scope: who may defer, and what is made durable.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::error::CogniGraphError;

#[derive(Default)]
struct Store {
    synced: AtomicUsize,
    fail: bool,
}

impl DurableSync for Store {
    fn make_durable(&self) -> Result<()> {
        self.synced.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(CogniGraphError::BackendError("sync failed".into()));
        }
        Ok(())
    }
}

fn id(store: &Arc<Store>) -> usize {
    Arc::as_ptr(store) as usize
}

#[tokio::test]
async fn outside_a_scope_nothing_is_deferred() {
    let store = Arc::new(Store::default());
    assert!(!durability_deferred());
    assert!(!defer_commit(id(&store), || store.clone()));
    assert_eq!(store.synced.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn each_store_is_made_durable_once_after_the_work() {
    let (a, b) = (Arc::new(Store::default()), Arc::new(Store::default()));
    let (output, durable) = with_deferred_durability(async {
        assert!(durability_deferred());
        for _ in 0..3 {
            assert!(defer_commit(id(&a), || a.clone()));
        }
        assert!(defer_commit(id(&b), || b.clone()));
        // Nothing is made durable while the work runs.
        assert_eq!(a.synced.load(Ordering::SeqCst), 0);
        7
    })
    .await;
    assert_eq!(output, 7);
    assert!(durable.is_ok());
    assert_eq!(a.synced.load(Ordering::SeqCst), 1);
    assert_eq!(b.synced.load(Ordering::SeqCst), 1);
    assert!(!durability_deferred());
}

#[tokio::test]
async fn failed_work_is_still_made_durable() {
    let store = Arc::new(Store::default());
    let (output, durable) = with_deferred_durability(async {
        defer_commit(id(&store), || store.clone());
        Err::<(), &str>("row 3 failed")
    })
    .await;
    assert_eq!(output, Err("row 3 failed"));
    assert!(durable.is_ok());
    assert_eq!(store.synced.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_store_that_cannot_be_made_durable_is_reported() {
    let store = Arc::new(Store {
        fail: true,
        ..Store::default()
    });
    let (_, durable) = with_deferred_durability(async {
        defer_commit(id(&store), || store.clone());
    })
    .await;
    assert!(durable.is_err());
}

#[tokio::test]
async fn a_nested_scope_leaves_the_commits_to_the_outer_one() {
    let store = Arc::new(Store::default());
    let (_, outer) = with_deferred_durability(async {
        let (_, inner) = with_deferred_durability(async {
            defer_commit(id(&store), || store.clone());
        })
        .await;
        assert!(inner.is_ok());
        assert_eq!(store.synced.load(Ordering::SeqCst), 0);
    })
    .await;
    assert!(outer.is_ok());
    assert_eq!(store.synced.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn another_task_does_not_inherit_the_scope() {
    let ((), durable) = with_deferred_durability(async {
        let spawned = tokio::spawn(async { durability_deferred() }).await.unwrap();
        assert!(!spawned);
    })
    .await;
    assert!(durable.is_ok());
}
