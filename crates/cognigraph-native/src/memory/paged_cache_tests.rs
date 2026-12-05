//! Paged document cache: recency, byte accounting and purges.

use serde_json::{Value, json};

use super::DocCache;

fn get(cache: &mut DocCache, collection: &str, key: &str) -> Option<Value> {
    cache.get(collection, key).map(|value| (*value).clone())
}

#[test]
fn collection_purge_preserves_other_entries_and_lru_accounting() {
    let mut cache = DocCache::new(30);
    cache.put("drop", "a", json!(1), 10);
    cache.put("keep", "a", json!(2), 10);
    cache.put("drop", "b", json!(3), 10);
    cache.remove_collection("drop");
    cache.remove_collection("drop");
    assert_eq!(cache.bytes(), 10);
    assert_eq!(cache.len(), 1);
    assert_eq!(get(&mut cache, "keep", "a"), Some(json!(2)));
    assert_eq!(get(&mut cache, "drop", "a"), None);
    cache.put("new", "b", json!(4), 25);
    assert_eq!(cache.bytes(), 25);
    assert_eq!(get(&mut cache, "keep", "a"), None);
    assert_eq!(get(&mut cache, "new", "b"), Some(json!(4)));
}

#[test]
fn a_purge_does_not_touch_a_collection_whose_name_extends_it() {
    let mut cache = DocCache::new(100);
    cache.put("doc", "a", json!(1), 10);
    cache.put("docs", "a", json!(2), 10);
    cache.remove_collection("doc");
    assert_eq!(get(&mut cache, "docs", "a"), Some(json!(2)));
    assert_eq!(get(&mut cache, "doc", "a"), None);
    assert_eq!(cache.bytes(), 10);
}

#[test]
fn a_hit_makes_the_entry_the_last_to_be_evicted() {
    let mut cache = DocCache::new(30);
    cache.put("c", "a", json!("a"), 10);
    cache.put("c", "b", json!("b"), 10);
    cache.put("c", "c", json!("c"), 10);
    assert_eq!(get(&mut cache, "c", "a"), Some(json!("a")));
    cache.put("c", "d", json!("d"), 10);
    assert_eq!(get(&mut cache, "c", "b"), None, "b was least recently used");
    assert_eq!(get(&mut cache, "c", "a"), Some(json!("a")));
    assert_eq!(cache.bytes(), 30);
}

#[test]
fn an_overwrite_replaces_value_and_size_and_counts_as_a_use() {
    let mut cache = DocCache::new(30);
    cache.put("c", "a", json!("old"), 10);
    cache.put("c", "b", json!("b"), 10);
    cache.put("c", "c", json!("c"), 10);
    cache.put("c", "a", json!("new"), 4);
    assert_eq!(cache.bytes(), 24);
    assert_eq!(cache.len(), 3);
    cache.put("c", "d", json!("d"), 10);
    assert_eq!(
        get(&mut cache, "c", "b"),
        None,
        "b is now least recently used"
    );
    assert_eq!(get(&mut cache, "c", "a"), Some(json!("new")));
    assert_eq!(cache.bytes(), 24);
}

#[test]
fn an_entry_larger_than_the_cache_is_not_kept_and_evicts_nothing() {
    let mut cache = DocCache::new(30);
    cache.put("c", "a", json!("a"), 10);
    cache.put("c", "b", json!("b"), 10);
    cache.put("c", "big", json!("big"), 31);
    assert_eq!(get(&mut cache, "c", "big"), None);
    assert_eq!(get(&mut cache, "c", "a"), Some(json!("a")));
    assert_eq!(get(&mut cache, "c", "b"), Some(json!("b")));
    assert_eq!(cache.bytes(), 20);
    // Overwriting a cached key with an oversized value must not leave the
    // old value behind.
    cache.put("c", "a", json!("huge"), 31);
    assert_eq!(get(&mut cache, "c", "a"), None);
    assert_eq!(cache.bytes(), 10);
}

#[test]
fn a_zero_cap_keeps_nothing() {
    let mut cache = DocCache::new(0);
    cache.put("c", "a", json!("a"), 1);
    assert_eq!(get(&mut cache, "c", "a"), None);
    assert_eq!(cache.bytes(), 0);
    assert_eq!(cache.len(), 0);
    cache.remove("c", "a");
    cache.remove_collection("c");
    assert_eq!(cache.bytes(), 0);
}

#[test]
fn removing_an_absent_key_changes_nothing() {
    let mut cache = DocCache::new(30);
    cache.put("c", "a", json!("a"), 10);
    cache.remove("c", "b");
    cache.remove("other", "a");
    assert_eq!(cache.bytes(), 10);
    assert_eq!(get(&mut cache, "c", "a"), Some(json!("a")));
}
