//! Each capability CAS fixture owns its directory: fixtures created together,
//! as parallel tests in one binary create them, never share a path, and
//! dropping one leaves the others' files in place.

use super::*;

#[test]
fn fixtures_created_together_never_share_a_directory() {
    let roots: Vec<TestCasRoot> = (0..64).map(|_| TestCasRoot::new()).collect();
    let mut paths: Vec<&PathBuf> = roots.iter().map(|root| &root.0).collect();
    paths.sort();
    paths.dedup();
    assert_eq!(
        paths.len(),
        roots.len(),
        "two live fixtures share a directory"
    );
    for root in &roots {
        assert!(
            root.0.join("tenants").is_dir(),
            "fixture lost its tenants root: {}",
            root.0.display()
        );
    }
}

#[test]
fn dropping_a_fixture_leaves_the_others_in_place() {
    let kept = TestCasRoot::new();
    fs::write(kept.0.join("tenants").join("marker"), b"kept").expect("write marker");
    for _ in 0..64 {
        drop(TestCasRoot::new());
    }
    assert_eq!(
        fs::read(kept.0.join("tenants").join("marker")).expect("marker survives other fixtures"),
        b"kept"
    );
}

#[test]
fn a_dropped_fixture_removes_its_own_directory() {
    let root = TestCasRoot::new();
    let path = root.0.clone();
    assert!(path.join("tenants").is_dir());
    drop(root);
    assert!(!path.exists(), "fixture left {} behind", path.display());
}
