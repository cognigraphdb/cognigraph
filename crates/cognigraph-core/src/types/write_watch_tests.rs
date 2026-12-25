//! What a watch notes, what a guard refuses, and what is left behind.
use super::*;

fn write(key: &str) -> impl Iterator<Item = (&str, Option<&str>)> {
    std::iter::once(("notes", Some(key)))
}

fn check(store: &WriteWatches, collection: &str, key: &str) -> Result<()> {
    store.check(std::iter::once((collection, key)))
}

#[tokio::test]
async fn a_guard_refuses_only_documents_others_wrote_since() {
    let store = WriteWatches::default();
    store.note(write("before"));
    let watch = store.start("notes");
    store.note(write("a"));
    store.note(std::iter::once(("other", Some("b"))));
    assert!(watch.changed("a"));
    for key in ["before", "b"] {
        assert!(!watch.changed(key));
        watch
            .guard(async { check(&store, "notes", key) })
            .await
            .unwrap();
    }
    let refused = watch.guard(async { check(&store, "notes", "a") }).await;
    assert!(matches!(refused, Err(CogniGraphError::DocumentConflict(_))));
    // Another collection is not watched, and outside a guard nothing is.
    watch
        .guard(async { check(&store, "other", "a") })
        .await
        .unwrap();
    check(&store, "notes", "a").unwrap();
}

#[tokio::test]
async fn a_statement_does_not_note_its_own_writes_in_any_of_its_watches() {
    let store = WriteWatches::default();
    let first = store.start("notes");
    let stranger = store.start("notes");
    first.guard(async { store.note(write("a")) }).await;
    assert!(!first.changed("a"));
    assert!(stranger.changed("a"));

    let second = first.guard(async { store.start("notes") }).await;
    second.guard(async { store.note(write("b")) }).await;
    assert!(!first.changed("b") && !second.changed("b"));
    stranger.guard(async { store.note(write("c")) }).await;
    assert!(first.changed("c") && second.changed("c"));
}

#[tokio::test]
async fn a_dropped_collection_and_another_store_change_everything() {
    let store = WriteWatches::default();
    let watch = store.start("notes");
    store.note(std::iter::once(("notes", None)));
    assert!(watch.changed("anything"));

    let watch = store.start("notes");
    let reopened = WriteWatches::default();
    let refused = watch.guard(async { check(&reopened, "notes", "a") }).await;
    assert!(refused.is_err());
    assert!(watch.changed("a"));
}

#[test]
fn too_many_keys_to_tell_apart_change_everything() {
    let store = WriteWatches::default();
    let watch = store.start("notes");
    let keys: Vec<String> = (0..=MOST_KEYS).map(|n| n.to_string()).collect();
    let all = |keys: &[String]| {
        store.note(keys.iter().map(|key| ("notes", Some(key.as_str()))));
    };
    all(&keys[..MOST_KEYS]);
    assert!(watch.changed("0") && !watch.changed("untouched"));
    all(&keys[MOST_KEYS..]);
    assert!(watch.changed("untouched"));
    assert!(!store.start("notes").changed("untouched"));
}

#[test]
fn a_dropped_watch_leaves_nothing_behind() {
    let store = WriteWatches::default();
    let (first, second) = (store.start("notes"), store.start("notes"));
    drop(first);
    store.note(write("a"));
    assert!(second.changed("a"));
    drop(second);
    assert!(store.0.observers().is_empty());
}
