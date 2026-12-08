//! The failed sign-in throttle: per account and source, per source, a
//! sliding window, and a bounded table.

use std::net::{IpAddr, Ipv4Addr};

use super::*;

const T0: u64 = 1_800_000_000;

fn ip(last: u8) -> Option<IpAddr> {
    Some(IpAddr::V4(Ipv4Addr::new(192, 0, 2, last)))
}

fn fail(throttle: &LoginThrottle, account: &str, source: Option<IpAddr>, times: usize, at: u64) {
    for _ in 0..times {
        throttle.failed(account, source, at);
    }
}

#[test]
fn an_account_is_refused_from_a_source_after_its_failures_and_not_elsewhere() {
    let throttle = LoginThrottle::default();
    fail(
        &throttle,
        "default/admin",
        ip(1),
        PER_ACCOUNT_AND_SOURCE - 1,
        T0,
    );
    assert_eq!(throttle.refused("default/admin", ip(1), T0), None);
    throttle.failed("default/admin", ip(1), T0 + 10);
    assert_eq!(
        throttle.refused("default/admin", ip(1), T0 + 10),
        Some(WINDOW_SECS - 10)
    );
    // Another source, another account, and the unknown source are not held.
    assert_eq!(throttle.refused("default/admin", ip(2), T0 + 10), None);
    assert_eq!(throttle.refused("default/bob", ip(1), T0 + 10), None);
    assert_eq!(throttle.refused("default/admin", None, T0 + 10), None);
}

#[test]
fn the_window_slides_and_a_wait_names_when_the_oldest_failure_expires() {
    let throttle = LoginThrottle::default();
    for n in 0..PER_ACCOUNT_AND_SOURCE as u64 {
        throttle.failed("a", ip(1), T0 + n * 60);
    }
    assert_eq!(
        throttle.refused("a", ip(1), T0 + 300),
        Some(WINDOW_SECS - 300)
    );
    assert_eq!(throttle.refused("a", ip(1), T0 + WINDOW_SECS - 1), Some(1));
    // The oldest failure leaves the window: one more attempt is allowed.
    assert_eq!(throttle.refused("a", ip(1), T0 + WINDOW_SECS), None);
}

#[test]
fn a_success_clears_the_account_at_that_source_only() {
    let throttle = LoginThrottle::default();
    fail(&throttle, "a", ip(1), PER_ACCOUNT_AND_SOURCE - 1, T0);
    fail(&throttle, "b", ip(1), 3, T0);
    throttle.succeeded("a", ip(1));
    fail(&throttle, "a", ip(1), PER_ACCOUNT_AND_SOURCE - 1, T0);
    assert_eq!(throttle.refused("a", ip(1), T0), None);
    // The source's own count keeps every failure.
    assert_eq!(
        throttle.source_failures(ip(1), T0),
        2 * (PER_ACCOUNT_AND_SOURCE - 1) + 3
    );
}

#[test]
fn a_source_is_refused_for_every_account_after_its_failures() {
    let throttle = LoginThrottle::default();
    for n in 0..PER_SOURCE {
        throttle.failed(&format!("user{n}"), ip(1), T0);
    }
    assert_eq!(
        throttle.refused("someone-new", ip(1), T0 + 5),
        Some(WINDOW_SECS - 5)
    );
    assert_eq!(throttle.refused("someone-new", ip(2), T0 + 5), None);
}

#[test]
fn the_table_stays_bounded_and_drops_the_stalest_first() {
    let throttle = LoginThrottle::with_capacity(4);
    for n in 0..4u64 {
        throttle.failed(&format!("u{n}"), ip(n as u8), T0 + n);
    }
    throttle.failed("u9", ip(9), T0 + 9);
    let (pairs, sources) = throttle.sizes();
    assert!(
        pairs <= 4 && sources <= 4,
        "{pairs} pairs, {sources} sources"
    );
    // The stalest entry went; the newest stays.
    assert_eq!(throttle.source_failures(ip(0), T0 + 9), 0);
    assert_eq!(throttle.source_failures(ip(9), T0 + 9), 1);
    // Expired entries are dropped before anything live is.
    let throttle = LoginThrottle::with_capacity(2);
    throttle.failed("old", ip(1), T0);
    throttle.failed("live", ip(2), T0 + WINDOW_SECS);
    throttle.failed("new", ip(3), T0 + WINDOW_SECS + 1);
    assert_eq!(throttle.source_failures(ip(2), T0 + WINDOW_SECS + 1), 1);
    assert_eq!(throttle.source_failures(ip(3), T0 + WINDOW_SECS + 1), 1);
}

#[test]
fn the_limit_is_configurable_and_the_source_allows_four_times_as_many() {
    let throttle = LoginThrottle::new(2);
    fail(&throttle, "a", ip(1), 1, T0);
    assert_eq!(throttle.refused("a", ip(1), T0), None);
    throttle.failed("a", ip(1), T0);
    assert!(throttle.refused("a", ip(1), T0).is_some());
    for n in 0..5 {
        throttle.failed(&format!("user{n}"), ip(2), T0);
    }
    assert_eq!(throttle.refused("new", ip(2), T0), None);
    fail(&throttle, "user9", ip(3), 1, T0);
    for n in 0..8 {
        throttle.failed(&format!("u{n}"), ip(4), T0);
    }
    assert!(throttle.refused("new", ip(4), T0).is_some());
}

#[test]
fn a_limit_of_zero_switches_the_throttle_off() {
    let throttle = LoginThrottle::new(0);
    fail(&throttle, "a", ip(1), 100, T0);
    assert_eq!(throttle.refused("a", ip(1), T0), None);
    assert_eq!(throttle.sizes(), (0, 0));
}
