//! What memory holds of a document: the tree has it as reads return it, and
//! its vector stands beside.

use serde_json::json;

use super::*;

#[test]
fn the_tree_holds_no_vector_and_the_whole_document_puts_it_back() {
    let mut state = NativeState::default();
    let doc = json!({"_key": "a", "text": "t", "embedding": [1, 0.5]});
    let held = state.put_resident("c", "a", doc.clone(), true).clone();
    assert_eq!(
        held,
        json!({"_key": "a", "text": "t", "_vector": {"dimension": 2}})
    );
    assert_eq!(state.whole_document("c", "a").unwrap(), doc);

    // Not kept: the tree drops it and no vector is left behind; the marker
    // stays on reads and never reaches the whole document.
    state.put_resident("c", "a", doc.clone(), false);
    assert_eq!(
        state.collections["c"]["a"]["_vector"],
        json!({"dimension": 2})
    );
    assert!(state.vector("c", "a").is_none());
    assert_eq!(
        state.whole_document("c", "a").unwrap(),
        json!({"_key": "a", "text": "t"})
    );

    // A rewrite without one removes the old one.
    state.put_resident("c", "a", doc, true);
    state.put_resident("c", "a", json!({"_key": "a"}), true);
    assert!(state.vector("c", "a").is_none());

    state.put_resident("c", "b", json!({"embedding": [2.0]}), true);
    assert!(state.remove_resident("c", "b"));
    assert!(state.vector("c", "b").is_none());
    assert!(!state.remove_resident("c", "b"));
    state.put_resident("c", "b", json!({"embedding": [2.0]}), true);
    state.forget_vectors("c");
    assert!(state.vector("c", "b").is_none());
}
