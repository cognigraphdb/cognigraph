//! The rate limiter and the recent-errors ring keep working after a panic
//! poisoned their lock, with the state they held.

use std::panic::{AssertUnwindSafe, catch_unwind};

use super::*;

/// Panic while holding `lock`, which poisons it.
fn poison<T>(lock: &Mutex<T>) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _held = lock.lock().unwrap();
        panic!("poison the lock");
    }));
    assert!(lock.is_poisoned());
}

fn event(path: &str) -> ErrorEvent {
    ErrorEvent {
        seq: 0,
        at: 0,
        method: "GET".into(),
        path: path.into(),
        status: 500,
        latency_ms: 1,
        message: "failed".into(),
        tenant: None,
    }
}

#[test]
fn the_rate_limiter_keeps_counting_after_its_lock_is_poisoned() {
    let limiter = RateLimiter::new(2, 60);
    let ip: IpAddr = "192.0.2.7".parse().unwrap();
    assert!(limiter.allow(ip, 120));
    poison(&limiter.windows);
    // The request counted before the panic still counts.
    assert!(limiter.allow(ip, 120));
    assert!(!limiter.allow(ip, 120));
}

#[test]
fn the_error_ring_keeps_recording_after_its_lock_is_poisoned() {
    let errors = RecentErrors::new(4);
    errors.record(event("/before"));
    poison(&errors.events);
    errors.record(event("/after"));
    let paths: Vec<String> = errors
        .snapshot(None, false)
        .into_iter()
        .map(|event| event.path)
        .collect();
    assert_eq!(paths, ["/after", "/before"]);
}
