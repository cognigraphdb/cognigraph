//! Which rows the sidecar file holds: the most common non-empty length, the
//! longer on a tie; the other lengths are held apart and empty vectors by
//! neither.

use super::{SidecarEntry, partition};

fn entry(key: &str, len: usize) -> SidecarEntry {
    SidecarEntry {
        key: key.into(),
        vector: vec![1.0; len],
        model: None,
    }
}

fn keys(entries: &[SidecarEntry]) -> Vec<&str> {
    entries.iter().map(|entry| entry.key.as_str()).collect()
}

#[test]
fn the_most_common_length_goes_to_the_file_even_when_another_sorts_first() {
    let (dim, base, extras) = partition(vec![
        entry("0wide", 5),
        entry("a", 3),
        entry("b", 3),
        entry("c", 7),
    ]);
    assert_eq!(dim, 3);
    assert_eq!(keys(&base), ["a", "b"]);
    assert_eq!(keys(&extras), ["0wide", "c"]);
}

#[test]
fn a_tie_goes_to_the_longer_length() {
    let (dim, base, extras) = partition(vec![entry("a", 3), entry("b", 5)]);
    assert_eq!(dim, 5);
    assert_eq!(keys(&base), ["b"]);
    assert_eq!(keys(&extras), ["a"]);
}

#[test]
fn empty_vectors_are_held_nowhere_even_when_most_common() {
    let (dim, base, extras) = partition(vec![
        entry("e1", 0),
        entry("e2", 0),
        entry("e3", 0),
        entry("a", 3),
    ]);
    assert_eq!(dim, 3);
    assert_eq!(keys(&base), ["a"]);
    assert!(extras.is_empty());
}

#[test]
fn only_empty_vectors_leave_an_empty_file() {
    let (dim, base, extras) = partition(vec![entry("e1", 0)]);
    assert_eq!(dim, 0);
    assert!(base.is_empty() && extras.is_empty());
}
