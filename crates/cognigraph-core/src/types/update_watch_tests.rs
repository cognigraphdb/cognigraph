//! Watch registration, invalidation and release.
use super::*;

#[test]
fn dropped_and_overlapping_watches_release_their_keys() {
    let registry = UpdateWatches::default();
    let first = registry.start("notes", vec!["a".into(), "a".into()]);
    let second = registry.start("notes", vec!["a".into()]);
    registry.invalidate(std::iter::once(("notes", Some("a"))));
    drop(first);
    assert!(registry.check(&second).is_err());
    let third = registry.start("notes", vec!["a".into()]);
    drop(second);
    registry.check(&third).unwrap();
    assert!(UpdateWatches::default().check(&third).is_err());
    registry.invalidate(std::iter::once(("notes", None)));
    assert!(registry.check(&third).is_err());
    drop(third);
    assert!(registry.0.lock().unwrap().is_empty());
}
