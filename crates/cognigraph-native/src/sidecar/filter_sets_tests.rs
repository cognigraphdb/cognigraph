//! What is kept of the filters of one file, and how much of it.

use std::sync::Arc;

use cognigraph_core::{FieldPredicate, PredicateOp, Result};
use serde_json::{Value, json};
use uuid::Uuid;

use super::super::{SidecarEntry, SidecarView, VectorSidecar};
use super::{
    COUNTED_FILTERS, FilterSet, FilterSets, LEAST_SHARE, LONGEST_FILTER, Nearest, set_name,
};

fn set(rows: u32, writes: u64) -> Arc<FilterSet> {
    Arc::new(FilterSet {
        rows: (0..rows).collect(),
        written: Default::default(),
        writes,
    })
}

fn is(value: Value) -> Vec<FieldPredicate> {
    vec![FieldPredicate {
        path: vec!["tag".into()],
        op: PredicateOp::Eq,
        value,
    }]
}

/// The bytes the kept sets are counted as, checked against their sum.
fn bytes(sets: &FilterSets) -> usize {
    let kept = sets.kept();
    let sum: usize = kept.sets.iter().map(|(_, (_, size))| size).sum();
    assert_eq!(kept.bytes, sum);
    kept.bytes
}

#[test]
fn the_sets_of_a_file_stay_within_its_share() {
    let sets = FilterSets::new(100_000);
    let most = 1_600_000;
    for i in 0..200 {
        sets.put(&format!("filter {i}"), &set(10_000, 0));
        // One that is used stays, however old it is.
        assert!(sets.get("filter 0").is_some(), "after {i}");
        assert!(bytes(&sets) <= most);
    }
    assert!(sets.get("filter 1").is_none());
    assert!(sets.get("filter 199").is_some());
    assert!(bytes(&sets) > most - 50_000, "the share is used");
    // The same filter again takes the place of what was kept for it.
    let before = bytes(&sets);
    sets.put("filter 199", &set(10_000, 1));
    assert_eq!(bytes(&sets), before);
}

#[test]
fn a_small_file_has_room_for_many_filters() {
    let sets = FilterSets::new(500);
    let name = |i: usize| format!("the documents of customer {i}");
    for i in 0..1_000 {
        sets.put(&name(i), &set(20, 0));
    }
    assert!((0..1_000).all(|i| sets.get(&name(i)).is_some()));
    for i in 0..10_000 {
        sets.put(&format!("filter {i}"), &set(20, 0));
    }
    assert!(bytes(&sets) <= LEAST_SHARE);
}

/// Searches that need the same rows wait for each other, so whatever one finds
/// must be there for the next.
#[test]
fn a_set_of_every_row_is_kept_whatever_the_size_of_the_file() {
    for rows in [0, 1, 100, 1_000, 200_000] {
        let sets = FilterSets::new(rows);
        // As many in the delta as there can be before the file is built again.
        let delta = (rows / 10).max(64);
        let every = Arc::new(FilterSet {
            rows: (0..rows as u32).collect(),
            written: (0..delta).map(|i| format!("w{i}").into()).collect(),
            writes: 1,
        });
        let name = "n".repeat(LONGEST_FILTER);
        sets.put(&name, &every);
        assert!(sets.get(&name).is_some(), "{rows} rows");
    }
}

#[test]
fn an_older_set_does_not_replace_a_newer_one() {
    let sets = FilterSets::new(100);
    sets.put("filter", &set(3, 7));
    sets.put("filter", &set(5, 6));
    assert_eq!(sets.get("filter").unwrap(), set(3, 7));
    sets.put("filter", &set(4, 8));
    assert_eq!(sets.get("filter").unwrap(), set(4, 8));
    bytes(&sets);
}

#[test]
fn a_filter_is_named_by_its_text_up_to_a_length() {
    assert_eq!(set_name(&is(json!(1))), set_name(&is(json!(1))));
    assert_ne!(set_name(&is(json!(1))), set_name(&is(json!("1"))));
    assert_ne!(set_name(&is(json!(1))), set_name(&is(json!(true))));
    let around = set_name(&is(json!(""))).unwrap().len();
    let text = |len: usize| is(json!("x".repeat(len - around)));
    let longest = set_name(&text(LONGEST_FILTER)).unwrap();
    assert_eq!(longest.len(), LONGEST_FILTER);
    assert_eq!(set_name(&text(LONGEST_FILTER + 1)), None);
}

struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Rows `a` to `e` of two numbers and `b2` and `d2` of three.
fn sidecar() -> (TempDir, Arc<VectorSidecar>) {
    let dir = std::env::temp_dir().join(format!("cg-filter-sets-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = TempDir(dir);
    let short = |key: &str, x: f64| SidecarEntry::new(key.into(), &[x, 1.0], None);
    let long = |key: &str| SidecarEntry::new(key.into(), &[1.0, 1.0, 1.0], None);
    let base = vec![
        short("a", 5.0),
        short("b", 4.0),
        short("c", 3.0),
        short("d", 2.0),
        short("e", 1.0),
    ];
    let path = dir.0.join("data.vectors");
    let extras = vec![long("b2"), long("d2")];
    let sidecar = VectorSidecar::build(&path, Uuid::new_v4(), 2, base, extras).unwrap();
    (dir, Arc::new(sidecar))
}

fn no_one(_: &str) -> Result<bool> {
    panic!("nothing is to be judged")
}

fn scan(view: &SidecarView, set: &FilterSet, query: &[f64]) -> String {
    let found = view.scan_set(query, 9, None, set).into_iter();
    found.map(|(_, key)| key).collect::<Vec<_>>().join(" ")
}

#[test]
fn a_set_names_rows_of_the_file_and_rows_written_since() {
    let (_dir, sidecar) = sidecar();
    sidecar.apply_delta("c", Some(&[9.0, 1.0]), None).unwrap();
    sidecar.apply_delta("f", Some(&[8.0, 1.0]), None).unwrap();
    sidecar.apply_delta("a", None, None).unwrap();
    let view = sidecar.view().unwrap();
    let report = |found: &mut dyn FnMut(&str)| {
        // In the order of the keys, with one that has no vector at all.
        for key in ["a", "b", "b2", "c", "d2", "f", "none"] {
            found(key);
        }
        Ok(())
    };
    let set = view.passing(Some("filter"), no_one, report).unwrap();
    assert_eq!(*set.rows, [1, 5, 6]);
    assert_eq!(scan(&view, &set, &[1.0, 0.0]), "c f b");
    assert_eq!(scan(&view, &set, &[1.0, 1.0, 1.0]), "b2 d2");
    // It is there for the next search, and without a name it is not.
    assert_eq!(view.known("filter", 9, no_one).unwrap().unwrap(), set);
    view.passing(None, no_one, report).unwrap();
    assert_eq!(view.known("another", 9, no_one).unwrap(), None);
}

/// The walk was made after the writes, so it reports the rows as they are then.
#[test]
fn an_earlier_view_gets_the_rows_of_its_moment_from_a_later_set() {
    let (_dir, sidecar) = sidecar();
    let earlier = sidecar.view().unwrap();
    sidecar
        .apply_delta("d2", Some(&[1.0, 1.0, 1.0]), None)
        .unwrap();
    sidecar.apply_delta("a", None, None).unwrap();
    let later = sidecar.view().unwrap();
    let report = |found: &mut dyn FnMut(&str)| {
        found("c");
        Ok(())
    };
    let set = later.passing(Some("filter"), no_one, report).unwrap();
    assert_eq!(*set.rows, [2]);
    let passed = |key: &str| Ok(["a", "d2"].contains(&key));
    let set = earlier.known("filter", 9, passed).unwrap().unwrap();
    // One row before and one after, which has another length.
    assert_eq!(*set.rows, [0, 2, 6]);
    assert_eq!(scan(&earlier, &set, &[1.0, 0.0]), "a c");
    assert_eq!(scan(&earlier, &set, &[1.0, 1.0, 1.0]), "d2");
    // The later one is still there for the next search.
    assert_eq!(
        *later.known("filter", 9, no_one).unwrap().unwrap().rows,
        [2]
    );
}

/// A set large enough to be scanned in pieces finds what a scan of every row
/// finds, with the ties in the same order.
#[test]
fn a_large_set_is_scanned_like_the_whole_file() {
    let dir = std::env::temp_dir().join(format!("cg-filter-sets-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = TempDir(dir);
    let entry = |i: u32| {
        // Seventy directions, so that many scores are equal.
        let model = if i.is_multiple_of(3) { "a" } else { "b" };
        let vector = [f64::from(i % 70) - 30.0, 7.0];
        SidecarEntry::new(format!("k{i:05}"), &vector, Some(model))
    };
    let path = dir.0.join("data.vectors");
    let rows = (0..20_000).map(entry).collect();
    let sidecar = VectorSidecar::build(&path, Uuid::new_v4(), 2, rows, Vec::new()).unwrap();
    let sidecar = Arc::new(sidecar);
    for i in 0..50 {
        let key = format!("k{:05}", i * 390);
        sidecar
            .apply_delta(&key, Some(&[1.0, 0.1]), Some("a"))
            .unwrap();
    }
    let view = sidecar.view().unwrap();
    let passes = |key: &str| !key.ends_with('7');
    let report = |found: &mut dyn FnMut(&str)| {
        let keys = sidecar.keys.iter().filter(|key| passes(key));
        keys.for_each(|key| found(key));
        Ok(())
    };
    let set = view.passing(Some("filter"), no_one, report).unwrap();
    assert!(set.rows.len() > 17_000);
    for query in [[1.0, 0.0], [-1.0, 0.4], [0.1, 1.0]] {
        for (take, model) in [
            (1, None),
            (500, Some("a")),
            (3_000, None),
            (30_000, Some("b")),
        ] {
            let every = view.scan_top(&query, take, model, passes);
            assert_eq!(
                view.scan_set(&query, take, model, &set),
                every,
                "{query:?} {take}"
            );
        }
    }
}

/// Only what one filter cost counts for it, and it counts once.
#[test]
fn a_walk_pays_when_half_as_many_rows_were_judged() {
    let (_dir, sidecar) = sidecar();
    let view = sidecar.view().unwrap();
    let judged = |name: &str, judged| {
        let search = Nearest {
            judged,
            passed: 1,
            scans: 1,
        };
        view.found_near(name, search);
    };
    assert!(!view.walk_pays("filter", 7));
    judged("filter", 2);
    judged("another", 2);
    assert!(!view.walk_pays("filter", 7));
    judged("filter", 1);
    assert!(view.walk_pays("filter", 7));
    // The others go on without it while one search makes the walk.
    assert!(!view.walk_pays("filter", 7));
    assert!(!view.walk_pays("another", 7));
    // What is counted has a bound; the filters unused for longest go first.
    for i in 0..COUNTED_FILTERS {
        judged(&format!("filter {i}"), 3);
    }
    assert_eq!(sidecar.filter_sets.kept().near.len(), COUNTED_FILTERS);
    judged("another", 2);
    assert!(!view.walk_pays("another", 7));
    assert!(view.walk_pays("filter 9", 7));
}

/// A scan counts for the walk by the vectors it looks at and by their length.
#[test]
fn scans_count_like_the_rows_judged_in_their_time() {
    let dir = std::env::temp_dir().join(format!("cg-filter-sets-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = TempDir(dir);
    // 1,000 vectors of 750 numbers: a scan is as much as ten rows.
    let entry = |i: u32| SidecarEntry::new(format!("k{i:04}"), &[1.0; 750], None);
    let path = dir.0.join("data.vectors");
    let rows = (0..1_000).map(entry).collect();
    let sidecar = VectorSidecar::build(&path, Uuid::new_v4(), 750, rows, Vec::new()).unwrap();
    let view = Arc::new(sidecar).view().unwrap();
    let search = Nearest {
        judged: 32,
        passed: 32,
        scans: 2,
    };
    // 52 a search, and 500 are half of the documents. All of it counts once.
    for _ in 0..3 {
        for _ in 0..9 {
            view.found_near("filter", search);
            assert!(!view.walk_pays("filter", 1_000));
        }
        view.found_near("filter", search);
        assert!(view.walk_pays("filter", 1_000));
    }
}

/// The next search looks as far as the last one had to, for as many as it
/// needs itself.
#[test]
fn a_search_is_told_how_far_the_last_one_looked() {
    let (_dir, sidecar) = sidecar();
    let view = sidecar.view().unwrap();
    assert_eq!(view.last_reach("filter", 32), None);
    let search = |judged, passed| Nearest {
        judged,
        passed,
        scans: 1,
    };
    view.found_near("filter", search(5_000, 32));
    view.found_near("filter", search(320, 32));
    assert_eq!(view.last_reach("filter", 32), Some(320));
    assert_eq!(view.last_reach("filter", 80), Some(800));
    assert_eq!(view.last_reach("another", 32), None);
    // Also while one of them makes the walk.
    assert!(view.walk_pays("filter", 7));
    assert_eq!(view.last_reach("filter", 32), Some(320));
    // None passed, so one may be the next.
    view.found_near("filter", search(100, 0));
    assert_eq!(view.last_reach("filter", 32), Some(3_200));
    // What a walk found is used from then on.
    view.passing(Some("filter"), no_one, |_| Ok(())).unwrap();
    assert_eq!(view.last_reach("filter", 32), None);
}

#[test]
fn a_file_with_rows_out_of_order_is_not_opened() {
    let (dir, sidecar) = sidecar();
    let revision = sidecar.applied_revision();
    drop(sidecar);
    let path = dir.0.join("data.vectors");
    assert!(VectorSidecar::open_if_current(&path, revision).is_some());
    let built = std::fs::read(&path).unwrap();
    // Each key is written after its length, and the model's absence after it.
    for (from, to) in [("b", "a"), ("d", "b"), ("d2", "a2")] {
        let entry = |key: &str| {
            let mut entry = (key.len() as u32).to_le_bytes().to_vec();
            entry.extend_from_slice(key.as_bytes());
            entry.extend_from_slice(&u32::MAX.to_le_bytes());
            entry
        };
        let mut bytes = built.clone();
        let at = bytes
            .windows(entry(from).len())
            .position(|w| w == entry(from));
        let at = at.unwrap();
        bytes[at..at + entry(to).len()].copy_from_slice(&entry(to));
        std::fs::write(&path, bytes).unwrap();
        let opened = VectorSidecar::open_if_current(&path, revision);
        assert!(opened.is_none(), "{from} is now {to}");
    }
}
