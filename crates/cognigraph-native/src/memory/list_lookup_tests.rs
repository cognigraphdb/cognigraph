//! An `IN` list is looked up one value at a time in every index an `==`
//! uses: a unique one, a non-unique one, also together with an `==` on the
//! other fields of a compound one, and the endpoints of an edge. A list that
//! names more than a small part of the collection is answered by the scan.
//! Either way the rows, and their order, are those of the scan.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use cognigraph_core::{
    CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp, PredicateSet,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{NativeBackend, StorageMode, VectorMode};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-list-lookup-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MODES: [&str; 3] = ["memory", "resident", "paged"];

fn open(dir: &TempDir, mode: &str) -> NativeBackend {
    match mode {
        "memory" => NativeBackend::new(),
        "resident" => NativeBackend::open(dir.0.join("resident.redb")).unwrap(),
        _ => NativeBackend::open_with_modes(
            dir.0.join("paged.redb"),
            VectorMode::Sidecar,
            StorageMode::Paged,
            1 << 20,
        )
        .unwrap(),
    }
}

fn block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn predicate(path: &str, op: PredicateOp, value: Value) -> FieldPredicate {
    FieldPredicate {
        path: path.split('.').map(str::to_string).collect(),
        op,
        value,
    }
}

fn eq(path: &str, value: Value) -> FieldPredicate {
    predicate(path, PredicateOp::Eq, value)
}

fn any_of(path: &str, value: Value) -> FieldPredicate {
    predicate(path, PredicateOp::In, value)
}

fn index(name: &str, fields: &[&str], unique: bool) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: fields.iter().map(|f| f.to_string()).collect(),
        unique,
        sparse: unique,
        name: Some(name.into()),
    }
}

/// 800 rows, so a list may name 100 of them; five rows share each `group`.
const ROWS: usize = 800;

fn seed(backend: &NativeBackend) {
    block(backend.ensure_collection("rows", CollectionType::Document)).unwrap();
    for def in [
        index("mail", &["mail"], true),
        index("group", &["group"], false),
        index("space_chunk", &["space", "p.chunk"], false),
    ] {
        block(backend.ensure_index("rows", &def)).unwrap();
    }
    let rows = (0..ROWS)
        .map(|i| {
            // Written in both spellings, and in an order that is not the
            // order of the keys.
            let group = if i % 2 == 0 {
                json!(i % 160)
            } else {
                json!((i % 160) as f64)
            };
            json!({"_key": format!("r{:03}", (i * 7) % ROWS), "mail": format!("m{i}@x"),
                   "group": group, "space": format!("s{}", i % 4),
                   "p": {"chunk": i % 100}, "n": i})
        })
        .collect();
    backend.bulk_insert("rows", rows).unwrap();
    for bare in [
        json!({"_key": "bare"}),
        json!({"_key": "listed", "group": [1]}),
    ] {
        block(backend.create_document("rows", bare)).unwrap();
    }
    block(backend.ensure_collection("links", CollectionType::Edge)).unwrap();
    let links = (0..ROWS)
        .map(|i| {
            json!({"_key": format!("l{:03}", (i * 7) % ROWS), "_from": format!("v/{}", i % 200),
                   "_to": format!("w/{}", i % 400), "relation_type": "to", "n": i})
        })
        .collect();
    backend.bulk_insert("links", links).unwrap();
}

/// The answer, checked against a full listing, and whether the call scanned.
fn scans(backend: &NativeBackend, collection: &str, predicates: &[FieldPredicate]) -> bool {
    let before = backend.filtered_scans.load(Ordering::SeqCst);
    let answer =
        block(backend.list_documents_filtered(collection, predicates, None, None, None)).unwrap();
    let scanned = backend.filtered_scans.load(Ordering::SeqCst) != before;
    let prepared = PredicateSet::new(predicates);
    let expected: Vec<Value> = block(backend.list_documents(collection, None, None))
        .unwrap()
        .into_iter()
        .filter(|row| prepared.matches(row))
        .collect();
    assert_eq!(answer, expected, "{predicates:?}");
    for (limit, offset) in [(Some(3), Some(2)), (Some(0), None), (None, Some(7))] {
        let page =
            block(backend.list_documents_filtered(collection, predicates, None, limit, offset))
                .unwrap();
        let expected: Vec<Value> = expected
            .iter()
            .skip(offset.unwrap_or(0))
            .take(limit.unwrap_or(usize::MAX))
            .cloned()
            .collect();
        assert_eq!(page, expected, "{predicates:?} {limit:?} {offset:?}");
    }
    scanned
}

#[test]
fn a_short_list_is_looked_up() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        seed(&backend);
        for (collection, predicates) in [
            (
                "rows",
                vec![any_of("mail", json!(["m7@x", "m3@x", "none", "m7@x", 5]))],
            ),
            // Each number in both spellings.
            ("rows", vec![any_of("group", json!([7, 8.0, 9, "7", true]))]),
            ("rows", vec![any_of("group", json!([])), eq("n", json!(1))]),
            ("rows", vec![any_of("n", json!([]))]),
            // Every field of the compound index, by an `==` or a list.
            (
                "rows",
                vec![
                    eq("space", json!("s1")),
                    any_of("p.chunk", json!([1, 5, 9.0, 2])),
                ],
            ),
            (
                "rows",
                vec![
                    any_of("p.chunk", json!([1, 6])),
                    any_of("space", json!(["s1", "s2", "s9"])),
                ],
            ),
            // The rest of the filter still applies.
            (
                "rows",
                vec![
                    predicate("n", PredicateOp::Gt, json!(300)),
                    any_of("group", json!([4, 5])),
                ],
            ),
            ("rows", vec![any_of("_key", json!(["r005", "r001", "zz"]))]),
            ("links", vec![any_of("_from", json!(["v/9", "v/1", "v/9"]))]),
            (
                "links",
                vec![any_of("_to", json!(["w/9", "w/1", "w/none"]))],
            ),
        ] {
            assert!(
                !scans(&backend, collection, &predicates),
                "{mode}: {predicates:?} scanned"
            );
        }
    }
}

/// Null and lists are stored in ways a lookup cannot name, and one such
/// value in the list leaves it to the scan. So does a field that has no
/// index, and a value that is not a list.
#[test]
fn a_list_no_index_can_answer_is_scanned() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        seed(&backend);
        for list in [json!(["v/1", null]), json!(["v/1", 3]), json!("v/1")] {
            let predicates = [any_of("_from", list)];
            assert!(scans(&backend, "links", &predicates), "{mode}");
        }
        for predicates in [
            vec![any_of("group", json!([1, null]))],
            vec![any_of("group", json!([[1], 2]))],
            vec![any_of("n", json!([1, 2]))],
            vec![any_of("group", json!(7))],
            vec![any_of("p.chunk", json!([1]))],
        ] {
            assert!(
                scans(&backend, "rows", &predicates),
                "{mode}: {predicates:?} did not scan"
            );
        }
    }
}

/// Up to an eighth of the collection is read one document at a time. The
/// values looked up and the documents they name both count.
#[test]
fn a_list_that_names_much_of_the_collection_is_scanned() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        seed(&backend);
        // Two spellings and five rows a value: 14 values are 98 reads of the
        // 100 that 802 rows allow, 15 are 105.
        let groups = |n: usize| any_of("group", (1..=n).collect::<Vec<_>>().into());
        assert!(!scans(&backend, "rows", &[groups(14)]), "{mode}");
        assert!(scans(&backend, "rows", &[groups(15)]), "{mode}");
        // One row a value: 50 values are 100 reads.
        let mails = |n: usize| {
            let list: Vec<String> = (0..n).map(|i| format!("m{i}@x")).collect();
            any_of("mail", list.into())
        };
        assert!(!scans(&backend, "rows", &[mails(50)]), "{mode}");
        assert!(scans(&backend, "rows", &[mails(51)]), "{mode}");
        // Values no row has are looked up all the same.
        let absent: Vec<String> = (0..101).map(|i| format!("no{i}")).collect();
        assert!(!scans(
            &backend,
            "rows",
            &[any_of("mail", absent[..100].into())]
        ));
        assert!(scans(&backend, "rows", &[any_of("mail", absent.into())]));
        // An endpoint: four edges leave each vertex, so 20 of them are 100.
        let from = |n: usize| {
            let list: Vec<String> = (0..n).map(|i| format!("v/{i}")).collect();
            any_of("_from", list.into())
        };
        assert!(!scans(&backend, "links", &[from(20)]), "{mode}");
        assert!(scans(&backend, "links", &[from(21)]), "{mode}");
        // A key names one document at most, so a list of keys has no limit.
        let keys = |n: usize| {
            let list: Vec<String> = (0..n).map(|i| format!("r{i:03}")).collect();
            any_of("_key", list.into())
        };
        assert!(!scans(&backend, "rows", &[keys(ROWS)]), "{mode}");
        // A list too long for one index leaves the others: the `==` answers.
        assert!(!scans(
            &backend,
            "rows",
            &[mails(300), eq("group", json!(4))]
        ));
    }
}

/// The index named for a filter is the one that was read for it.
#[test]
fn a_filter_names_the_index_it_is_read_by() {
    for mode in MODES {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        seed(&backend);
        let keys = |n: usize| {
            let list: Vec<String> = (0..n).map(|i| format!("r{i:03}")).collect();
            any_of("_key", list.into())
        };
        let group = || eq("group", json!(4));
        for (collection, predicates, expected) in [
            (
                "rows",
                vec![eq("_key", json!("r001"))],
                Some(("primary", "_key")),
            ),
            ("rows", vec![keys(3)], Some(("primary", "_key"))),
            (
                "rows",
                vec![eq("mail", json!("m1@x")), group()],
                Some(("mail", "mail")),
            ),
            (
                "rows",
                vec![any_of("mail", json!(["m1@x"]))],
                Some(("mail", "mail")),
            ),
            ("rows", vec![group()], Some(("group", "group"))),
            (
                "rows",
                vec![any_of("group", json!([1, 2]))],
                Some(("group", "group")),
            ),
            // The one that names fewer documents: five have the group.
            ("rows", vec![group(), keys(4)], Some(("primary", "_key"))),
            ("rows", vec![group(), keys(6)], Some(("group", "group"))),
            (
                "rows",
                vec![group(), any_of("mail", json!(["m1@x"]))],
                Some(("mail", "mail")),
            ),
            (
                "rows",
                vec![
                    group(),
                    any_of("mail", json!(["a", "b", "c", "d", "e", "f"])),
                ],
                Some(("group", "group")),
            ),
            (
                "rows",
                vec![any_of("p.chunk", json!([1, 6])), eq("space", json!("s1"))],
                Some(("space_chunk", "space, p.chunk")),
            ),
            // The field whose list is empty decides.
            (
                "rows",
                vec![group(), any_of("mail", json!([]))],
                Some(("mail", "mail")),
            ),
            ("rows", vec![group(), any_of("n", json!([]))], None),
            ("rows", vec![eq("n", json!(1))], None),
            ("rows", vec![eq("group", Value::Null)], None),
            ("rows", vec![any_of("group", json!([1, null]))], None),
            ("rows", vec![any_of("group", json!("1"))], None),
            ("rows", vec![], None),
            (
                "links",
                vec![eq("_to", json!("w/1"))],
                Some(("adjacency", "_to")),
            ),
            (
                "links",
                vec![any_of("_from", json!(["v/1", "v/2"]))],
                Some(("adjacency", "_from")),
            ),
            ("links", vec![any_of("_from", json!(["v/1", 2]))], None),
            ("nowhere", vec![eq("_key", json!("a"))], None),
        ] {
            let found = block(backend.filter_index(collection, &predicates)).unwrap();
            let found = found
                .as_ref()
                .map(|by| (by.index.as_str(), by.field.as_str()));
            assert_eq!(found, expected, "{mode}: {collection} {predicates:?}");
        }
    }
}

/// A handful is always looked up, however small the collection.
#[test]
fn a_small_collection_is_looked_up_too() {
    let backend = NativeBackend::new();
    block(backend.ensure_collection("few", CollectionType::Document)).unwrap();
    block(backend.ensure_index("few", &index("k", &["k"], false))).unwrap();
    for i in 0..20 {
        block(backend.create_document(
            "few",
            json!({"_key": format!("f{i:02}"), "k": format!("k{i}")}),
        ))
        .unwrap();
    }
    let list = |n: usize| {
        let list: Vec<String> = (0..n).map(|i| format!("k{i}")).collect();
        any_of("k", list.into())
    };
    assert!(!scans(&backend, "few", &[list(8)]), "16 reads");
    assert!(scans(&backend, "few", &[list(9)]), "18 reads");
}

/// What a lookup reads follows every write, in a store that was reopened.
#[test]
fn a_list_reads_what_was_written_after_it() {
    for mode in ["resident", "paged"] {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        seed(&backend);
        let lists = [
            any_of("group", json!([3, "moved"])),
            any_of("mail", json!(["m3@x", "moved@x"])),
        ];
        for list in &lists {
            assert!(!scans(&backend, "rows", std::slice::from_ref(list)));
        }
        block(backend.update_document(
            "rows",
            "r021",
            json!({"group": "moved", "mail": "moved@x"}),
        ))
        .unwrap();
        block(backend.delete_document("rows", "r028")).unwrap();
        block(backend.create_document("rows", json!({"_key": "a", "group": 3.0}))).unwrap();
        for list in &lists {
            assert!(!scans(&backend, "rows", std::slice::from_ref(list)));
        }
        drop(backend);
        let backend = open(&dir, mode);
        for list in &lists {
            assert!(!scans(&backend, "rows", std::slice::from_ref(list)));
        }
    }
}

#[test]
fn a_missing_collection_is_an_error_for_any_list() {
    let backend = NativeBackend::new();
    for list in [json!([]), json!(["a"])] {
        for path in ["_key", "_from", "k"] {
            let answer = block(backend.list_documents_filtered(
                "nowhere",
                &[any_of(path, list.clone())],
                None,
                None,
                None,
            ));
            assert!(answer.is_err(), "{path} IN {list}");
        }
    }
}
