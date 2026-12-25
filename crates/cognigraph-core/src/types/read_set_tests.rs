//! What a read set takes for changed, and what its guard refuses.
use super::*;
use crate::{CogniGraphError, WriteWatches};

fn note(store: &WriteWatches, collection: &str, key: Option<&str>) {
    store.note(std::iter::once((collection, key)));
}

fn write(store: &WriteWatches) -> crate::Result<()> {
    store.check(std::iter::once(("results", "r")))
}

/// Reads of `a` in one collection and of all of another one.
fn reads(store: &WriteWatches) -> ReadSet {
    let reads = ReadSet::default();
    for collection in ["accounts", "notes"] {
        assert!(!reads.watches(collection));
        reads.watch(collection, store.start(collection));
        assert!(reads.watches(collection));
    }
    reads.note_key("accounts", "a");
    reads.note_collection("notes");
    reads
}

#[test]
fn only_a_write_to_what_was_read_counts() {
    let store = WriteWatches::default();
    let first = reads(&store);
    note(&store, "accounts", Some("b"));
    note(&store, "other", Some("a"));
    assert!(!first.changed());
    note(&store, "accounts", Some("a"));
    assert!(first.changed());

    let second = reads(&store);
    assert!(!second.changed());
    note(&store, "notes", Some("anything"));
    assert!(second.changed());

    // A write without a key stands for the whole collection.
    let third = reads(&store);
    note(&store, "accounts", None);
    assert!(third.changed());
}

#[test]
fn a_collection_with_too_many_keys_counts_as_a_whole() {
    let store = WriteWatches::default();
    let reads = ReadSet::default();
    reads.watch("accounts", store.start("accounts"));
    for key in 0..=MOST_KEYS {
        reads.note_key("accounts", &key.to_string());
    }
    note(&store, "accounts", Some("never read"));
    assert!(reads.changed());
}

#[tokio::test]
async fn a_guard_refuses_every_write_once_a_read_has_changed() {
    let store = WriteWatches::default();
    let reads = reads(&store);
    reads.guard(async { write(&store) }).await.unwrap();
    note(&store, "accounts", Some("a"));
    let refused = reads.guard(async { write(&store) }).await;
    assert!(matches!(refused, Err(CogniGraphError::DocumentConflict(_))));
    // Outside the guard nobody asks.
    write(&store).unwrap();
}

#[tokio::test]
async fn a_guard_refuses_a_write_to_another_store_than_the_one_read() {
    let store = WriteWatches::default();
    let reopened = WriteWatches::default();
    let reads = reads(&store);
    let refused = reads.guard(async { write(&reopened) }).await;
    assert!(matches!(refused, Err(CogniGraphError::DocumentConflict(_))));
    // Without a read there is nothing it could differ from.
    let nothing = ReadSet::default();
    nothing.guard(async { write(&reopened) }).await.unwrap();
}

/// Whoever found no collection depends on that, whatever keys were noted.
#[test]
fn a_collection_that_is_created_or_dropped_counts() {
    let store = WriteWatches::default();
    let reads = ReadSet::default();
    reads.watch("accounts", store.start("accounts"));
    note(&store, "accounts", Some("a"));
    assert!(!reads.changed());
    note(&store, "accounts", None);
    assert!(reads.changed());
}

/// What it takes in memory follows from how much was read, not from how long
/// the keys are, and is given back when a collection counts as a whole.
#[test]
fn its_weight_is_that_of_its_notes() {
    let store = WriteWatches::default();
    let reads = ReadSet::default();
    assert_eq!(reads.weight(), 0);
    reads.watch("accounts", store.start("accounts"));
    let empty = reads.weight();
    assert!(empty > 0);
    let long = "k".repeat(1 << 20);
    for _ in 0..3 {
        reads.note_key("accounts", &long);
    }
    let one = reads.weight() - empty;
    assert!((8..100).contains(&one), "{one}");
    for key in 0..100 {
        reads.note_key("accounts", &key.to_string());
    }
    assert_eq!(reads.weight(), empty + 101 * one);
    reads.note_collection("accounts");
    reads.note_key("accounts", "another");
    assert_eq!(reads.weight(), empty);

    let name = "n".repeat(10_000);
    reads.watch(&name, store.start(&name));
    reads.watch(&name, store.start(&name));
    let named = reads.weight() - empty;
    assert!((10_000..50_000).contains(&named), "{named}");

    for key in 0..2 * MOST_KEYS {
        reads.note_key(&name, &key.to_string());
    }
    assert_eq!(reads.weight(), empty + named);
}
