//! The rate limiter's bookkeeping: one prune per window, a bounded map,
//! IPv6 clients keyed by their /64, and IPv4-mapped peers keyed as IPv4.

use super::*;

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

#[test]
fn a_new_window_drops_every_earlier_client_at_once() {
    let limiter = RateLimiter::new(5, 60);
    for n in 1..=4 {
        assert!(limiter.allow(ip(&format!("10.0.0.{n}")), 0));
    }
    assert_eq!(limiter.tracked(), 4);
    assert!(limiter.allow(ip("10.0.0.9"), 60));
    assert_eq!(
        limiter.tracked(),
        1,
        "the earlier window's clients are gone"
    );
    assert!(limiter.allow(ip("10.0.0.1"), 61));
    assert_eq!(limiter.tracked(), 2);
}

#[test]
fn a_full_map_refuses_new_clients_and_still_counts_known_ones() {
    let limiter = RateLimiter::with_max_tracked(2, 60, 3);
    for n in 1..=3 {
        assert!(limiter.allow(ip(&format!("10.0.0.{n}")), 0));
    }
    assert!(
        !limiter.allow(ip("10.0.0.4"), 1),
        "a fourth client is refused"
    );
    assert_eq!(limiter.tracked(), 3, "the map does not grow past its cap");
    assert!(
        limiter.allow(ip("10.0.0.1"), 2),
        "a known client keeps its budget"
    );
    assert!(!limiter.allow(ip("10.0.0.1"), 3), "and its limit");
    assert!(
        limiter.allow(ip("10.0.0.4"), 60),
        "the next window has room again"
    );
}

#[test]
fn ipv6_clients_in_one_slash_64_share_a_budget() {
    let limiter = RateLimiter::new(2, 60);
    assert!(limiter.allow(ip("2001:db8:1:2::1"), 0));
    assert!(limiter.allow(ip("2001:db8:1:2:ffff::9"), 0));
    assert!(
        !limiter.allow(ip("2001:db8:1:2:abcd:1:2:3"), 0),
        "a third address in the same /64 is over the shared budget"
    );
    assert!(
        limiter.allow(ip("2001:db8:1:3::1"), 0),
        "the next /64 is another client"
    );
}

#[test]
fn ipv4_mapped_peers_are_keyed_as_their_ipv4_address() {
    let limiter = RateLimiter::new(1, 60);
    assert!(limiter.allow(ip("::ffff:192.0.2.1"), 0));
    assert!(
        limiter.allow(ip("::ffff:192.0.2.2"), 0),
        "two IPv4 clients on a dual-stack listener are not one /64"
    );
    assert!(
        !limiter.allow(ip("192.0.2.1"), 0),
        "the mapped and the plain form are one client"
    );
}

#[test]
fn a_clock_that_steps_back_starts_a_fresh_window() {
    let limiter = RateLimiter::new(1, 60);
    assert!(limiter.allow(ip("10.0.0.1"), 600));
    assert!(!limiter.allow(ip("10.0.0.1"), 601));
    assert!(limiter.allow(ip("10.0.0.1"), 0));
}
