//! The pool's bound, and the hash functions it runs.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_pool_runs_at_most_its_permits_at_once_and_finishes_all() {
    let pool = Arc::new(Pool::new(2));
    let running = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let calls: Vec<_> = (0..10)
        .map(|n| {
            let (pool, running, most) = (pool.clone(), running.clone(), most.clone());
            tokio::spawn(async move {
                pool.run(move || {
                    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(20));
                    running.fetch_sub(1, Ordering::SeqCst);
                    n
                })
                .await
                .unwrap()
            })
        })
        .collect();
    let mut done = Vec::new();
    for call in calls {
        done.push(call.await.unwrap());
    }
    assert_eq!(done, (0..10).collect::<Vec<_>>());
    assert_eq!(most.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_that_gives_up_keeps_its_permit_until_the_work_ends() {
    let pool = Arc::new(Pool::new(1));
    let running = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let work = |running: Arc<AtomicUsize>, most: Arc<AtomicUsize>| {
        move || {
            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(100));
            running.fetch_sub(1, Ordering::SeqCst);
        }
    };
    let first = tokio::spawn({
        let (pool, w) = (pool.clone(), work(running.clone(), most.clone()));
        async move { pool.run(w).await }
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    first.abort();
    pool.run(work(running.clone(), most.clone())).await.unwrap();
    assert_eq!(most.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_hash_verifies_its_password_only() {
    let stored = hash("correct horse").await.unwrap();
    assert!(stored.starts_with("$argon2"));
    assert!(matches(&stored, "correct horse").await.unwrap());
    assert!(!matches(&stored, "correct horse ").await.unwrap());
    assert_ne!(stored, hash("correct horse").await.unwrap(), "salted");
}

#[tokio::test]
async fn an_unparsable_hash_is_an_error_not_a_mismatch() {
    let error = matches("not-a-phc-string", "x").await.unwrap_err();
    assert!(error.to_string().contains("stored hash invalid"), "{error}");
    verify_nothing("anything").await.unwrap();
}
