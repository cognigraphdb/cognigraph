//! A stored shared entity matches a projected row only when key, name and
//! entity type all agree.

use serde_json::json;

use super::same_entity_identity;

#[test]
fn an_entity_matches_only_on_key_name_and_type() {
    let row = json!({"_key": "meridian", "name": "Meridian", "entity_type": "Organization"});
    let stored = json!({
        "_key": "meridian",
        "_id": "entities/meridian",
        "name": "Meridian",
        "entity_type": "Organization",
        "aliases": ["MRD"],
    });
    assert!(same_entity_identity(&stored, &row, "meridian"));
    for (field, value) in [
        ("_key", json!("other")),
        ("name", json!("Meridian Ltd")),
        ("entity_type", json!("Person")),
        ("name", json!(null)),
    ] {
        let mut changed = stored.clone();
        changed[field] = value.clone();
        assert!(
            !same_entity_identity(&changed, &row, "meridian"),
            "{field} = {value}"
        );
    }
    // The key the caller looked up must be the stored key.
    assert!(!same_entity_identity(&stored, &row, "compound-x"));
}
