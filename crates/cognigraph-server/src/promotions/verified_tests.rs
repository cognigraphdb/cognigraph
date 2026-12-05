//! The bounded set forgets its oldest entries first, and a fingerprint
//! changes with any byte of any input and with where one input ends.

use super::*;

#[test]
fn the_oldest_entries_are_forgotten_first() {
    let mut set = Remembered::with_capacity(2);
    assert!(set.insert("a").is_empty());
    assert!(set.insert("b").is_empty());
    assert!(set.insert("a").is_empty(), "a repeat is not a new entry");
    assert_eq!(set.insert("c"), ["a"]);
    assert!(!set.contains(&"a"));
    assert!(set.contains(&"b") && set.contains(&"c"));
    assert_eq!(set.insert("d"), ["b"]);
}

#[test]
fn a_verification_runs_until_it_passes_once() {
    let verified = VerifiedPayloads::default();
    let fingerprint = || {
        Fingerprint::new("kind", "tenant", "incarnation")
            .with("record")
            .unwrap()
    };
    let mut runs = 0;
    let failed: Result<(), &str> = verified.verify_once(fingerprint(), || {
        runs += 1;
        Err("refused")
    });
    assert!(failed.is_err());
    for _ in 0..3 {
        verified
            .verify_once(fingerprint(), || {
                runs += 1;
                Ok::<_, &str>(())
            })
            .unwrap();
    }
    assert_eq!(runs, 2, "a failure is not remembered; a pass is");
}

#[test]
fn fingerprints_differ_by_scope_input_and_boundary() {
    let id = |fingerprint: Fingerprint| fingerprint.finish();
    let base = id(Fingerprint::new("k", "t", "i").with("ab").unwrap());
    assert_ne!(
        base,
        id(Fingerprint::new("k", "t", "j").with("ab").unwrap())
    );
    assert_ne!(
        base,
        id(Fingerprint::new("kt", "", "i").with("ab").unwrap())
    );
    assert_ne!(
        base,
        id(Fingerprint::new("k", "t", "i").with("ac").unwrap())
    );
    let split = id(Fingerprint::new("k", "t", "i")
        .with(&12)
        .unwrap()
        .with(&3)
        .unwrap());
    let moved = id(Fingerprint::new("k", "t", "i")
        .with(&1)
        .unwrap()
        .with(&23)
        .unwrap());
    assert_ne!(split, moved);
}

#[test]
fn sizes_are_answered_only_for_the_digest_verified() {
    let mut sizes = VerifiedSizes::default();
    sizes.remember("key", "sha256:a", 10);
    assert_eq!(sizes.size("key", "sha256:a"), Some(10));
    assert_eq!(sizes.size("key", "sha256:b"), None);
    assert_eq!(sizes.size("other", "sha256:a"), None);
}
