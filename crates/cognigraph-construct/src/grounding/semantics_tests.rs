use super::*;

fn entities() -> Vec<EntityDef> {
    serde_json::from_value(serde_json::json!([
        {"name": "atorvastatin", "type": "drug", "aliases": []},
        {"name": "MI", "type": "condition", "aliases": []},
        {"name": "pain", "type": "symptom", "aliases": []},
        {"name": "rash", "type": "symptom", "aliases": []}
    ]))
    .unwrap()
}

fn signals(source: &str, relation: &str, target: &str, sentence: &str) -> Vec<String> {
    relation_semantics_signals(source, relation, target, &entities(), sentence)
}

/// "mi" inside "administered" and "migraine" is not the condition MI.
#[test]
fn a_target_name_inside_longer_words_is_reported_absent() {
    let found = signals(
        "atorvastatin",
        "TREATS",
        "MI",
        "Atorvastatin was administered to patients with migraine.",
    );
    assert!(
        found.iter().any(|s| s.contains("target absent")),
        "{found:?}"
    );
}

/// An embedded occurrence does not hide a later whole-word one.
#[test]
fn a_whole_word_target_after_an_embedded_one_is_present() {
    let found = signals(
        "atorvastatin",
        "TREATS",
        "MI",
        "Atorvastatin, administered daily, treats MI.",
    );
    assert!(
        !found.iter().any(|s| s.contains("target absent")),
        "{found:?}"
    );
}

/// "pain" inside "Spain" is not the symptom, so "Spain and rash" is no
/// enumeration of the two endpoints.
#[test]
fn an_embedded_surface_is_not_a_co_listed_endpoint() {
    let found = signals(
        "pain",
        "CAUSES",
        "rash",
        "After travel to Spain and rash clinics, nothing was found.",
    );
    assert!(!found.iter().any(|s| s.contains("co-listed")), "{found:?}");
}

/// The first whole-word occurrence counts even after an embedded one.
#[test]
fn a_co_listing_after_an_embedded_surface_is_still_found() {
    let found = signals("pain", "CAUSES", "rash", "Spain reported pain and rash.");
    assert!(found.iter().any(|s| s.contains("co-listed")), "{found:?}");
}
