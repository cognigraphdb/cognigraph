//! Ranges and sorted reads through an index: the rows and the order of a
//! scan and a stable sort, for values of every kind, through every kind of
//! write and in every storage mode, and no more rows read than needed.

use cognigraph_core::{
    BatchOp, CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexLookup, PredicateOp,
    PredicateSet, SortOrder, Summary, lookup_allowance, project_fields, value_order,
};
use serde_json::{Value, json};

use super::super::indexed_read::ROW_READS;
use super::super::paged_tests::Database;
use super::super::paged_traversal_move_tests::block;
use super::super::{NativeBackend, StorageMode, VectorMode};

fn stores(db: &Database) -> Vec<(&'static str, NativeBackend)> {
    let open = |name: &str, vectors, storage, cache| {
        let path = db.path().join(format!("{name}.redb"));
        NativeBackend::open_with_modes(path, vectors, storage, cache).unwrap()
    };
    use StorageMode::{Paged, Resident};
    use VectorMode::{Embedded, Sidecar};
    vec![
        ("memory", NativeBackend::new()),
        ("embedded", open("embedded", Embedded, Resident, 0)),
        ("sidecar", open("sidecar", Sidecar, Resident, 0)),
        ("paged", open("paged", Sidecar, Paged, 1 << 20)),
        ("uncached", open("uncached", Sidecar, Paged, 0)),
    ]
}

fn index(fields: &[&str], unique: bool, sparse: bool) -> IndexDef {
    let name = fields.join("_");
    serde_json::from_value(json!({"index_type": "persistent", "fields": fields,
        "unique": unique, "sparse": sparse, "name": name}))
    .unwrap()
}

fn path(path: &str) -> Vec<String> {
    path.split('.').map(str::to_string).collect()
}

fn is(field: &str, op: PredicateOp, value: Value) -> FieldPredicate {
    let path = path(field);
    FieldPredicate { path, op, value }
}

fn by(paths: &[&str], descending: bool) -> SortOrder {
    let paths = paths.iter().map(|p| path(p)).collect();
    SortOrder { paths, descending }
}

fn at<'v>(doc: &'v Value, path: &[String]) -> &'v Value {
    path.iter()
        .fold(doc, |value, part| value.get(part).unwrap_or(&Value::Null))
}

fn all(backend: &NativeBackend, collection: &str) -> Vec<Value> {
    block(backend.list_documents(collection, None, None)).unwrap()
}

/// What a scan and a stable sort make of the documents of a collection.
fn scanned(rows: &[Value], filter: &[FieldPredicate], sort: Option<&SortOrder>) -> Vec<Value> {
    let filter = PredicateSet::new(filter);
    let kept = rows.iter().filter(|doc| filter.matches(doc));
    let mut rows: Vec<Value> = kept.cloned().collect();
    if let Some(sort) = sort {
        rows.sort_by(|left, right| {
            let fields = sort.paths.iter();
            let orders = fields.map(|path| value_order(at(left, path), at(right, path)));
            let order = orders.fold(std::cmp::Ordering::Equal, |all, next| all.then(next));
            if sort.descending {
                order.reverse()
            } else {
                order
            }
        });
    }
    rows
}

fn sorted(
    backend: &NativeBackend,
    collection: &str,
    filter: &[FieldPredicate],
    sort: &SortOrder,
    limit: usize,
) -> Option<(Vec<Value>, String)> {
    let read = backend.list_documents_sorted(collection, filter, sort, None, limit);
    block(read).unwrap().map(|found| {
        let IndexLookup { index, .. } = found.by;
        (found.documents, index)
    })
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn of<'v, T>(&mut self, from: &'v [T]) -> &'v T {
        &from[self.below(from.len())]
    }
}

/// Values of every kind, with equal ones in several spellings and integers
/// that share a double.
fn values() -> Vec<Value> {
    vec![
        json!(null),
        json!(true),
        json!(false),
        json!(0),
        json!(-0.0),
        json!(1),
        json!(1.0),
        json!(2.5),
        json!(-3),
        json!(9_007_199_254_740_992_u64),
        json!(9_007_199_254_740_992.0),
        json!(9_007_199_254_740_993_u64),
        json!(u64::MAX),
        json!(i64::MIN),
        json!(1e300),
        json!(""),
        json!("a"),
        json!("B"),
        json!("é"),
        json!("z\u{0}"),
        json!([]),
        json!([1]),
        json!([1.0]),
        json!([1, "x"]),
        json!({"a": 1}),
        json!({"a": 1.0}),
        json!({"b": 0}),
    ]
}

fn document(random: &mut Random, values: &[Value], key: usize) -> Value {
    let mut doc = json!({"_key": format!("k{key:03}"), "u": format!("u{}", key * 7 % 300)});
    for field in ["n", "g", "t"] {
        // One in five has no such field.
        if random.below(5) > 0 {
            doc[field] = random.of(values).clone();
        }
    }
    match random.below(4) {
        0 => {}
        1 => doc["p"] = random.of(values).clone(),
        _ => doc["p"] = json!({"q": random.of(values)}),
    }
    doc
}

/// The indexes of each collection of the comparison.
fn layouts() -> Vec<(&'static str, Vec<IndexDef>)> {
    vec![
        ("one", vec![index(&["n"], false, false)]),
        ("nested", vec![index(&["p.q"], false, false)]),
        ("two", vec![index(&["g", "n"], false, false)]),
        ("three", vec![index(&["g", "n", "p.q"], false, false)]),
        ("sparse", vec![index(&["n"], false, true)]),
        ("sparse_two", vec![index(&["g", "n"], false, true)]),
        ("unique", vec![index(&["u"], true, false)]),
        (
            "all",
            vec![
                index(&["n"], false, false),
                index(&["g"], false, false),
                index(&["g", "n"], false, false),
                index(&["n", "g"], false, true),
                index(&["u"], true, false),
            ],
        ),
        ("none", vec![]),
    ]
}

/// Each store on a thread of its own: they wait for the disk most of the time.
#[test]
fn the_rows_and_their_order_are_those_of_a_scan() {
    let db = Database::new();
    std::thread::scope(|scope| {
        for (mode, backend) in stores(&db) {
            scope.spawn(move || compare(mode, &backend));
        }
    });
}

fn compare(mode: &str, backend: &NativeBackend) {
    const FIELDS: [&str; 7] = ["n", "g", "t", "p.q", "p", "u", "_key"];
    const OPS: [PredicateOp; 8] = [
        PredicateOp::Eq,
        PredicateOp::Eq,
        PredicateOp::Ne,
        PredicateOp::Lt,
        PredicateOp::Le,
        PredicateOp::Gt,
        PredicateOp::Ge,
        PredicateOp::Within,
    ];
    const SORTS: [&[&str]; 12] = [
        &["n"],
        &["g"],
        &["p.q"],
        &["u"],
        &["_key"],
        &["g", "n"],
        &["n", "g"],
        &["g", "n", "p.q"],
        &["n", "p.q"],
        &["g", "g", "n"],
        &["t"],
        &["p", "n"],
    ];
    let values = values();
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    for (collection, indexes) in layouts() {
        block(backend.ensure_collection(collection, CollectionType::Document)).unwrap();
        for index in indexes {
            block(backend.ensure_index(collection, &index)).unwrap();
        }
        let docs = (0..200).map(|key| document(&mut random, &values, key));
        backend.bulk_insert(collection, docs.collect()).unwrap();
    }
    let (mut read_in_order, mut by_range) = (0, 0);
    let (mut by_ranges, mut summaries) = (0, 0);
    for round in 0..6 {
        for (collection, _) in layouts() {
            let rows = all(backend, collection);
            for _ in 0..60 {
                let sorted_by = *random.of(&SORTS);
                let sort = by(sorted_by, random.below(2) == 0);
                let filter: Vec<FieldPredicate> = (0..random.below(4))
                    .map(|_| {
                        // Often one of the sort, as an index has them.
                        let of_sort = random.below(2) == 0;
                        let fields = if of_sort { sorted_by } else { &FIELDS };
                        let field = *random.of(fields);
                        let value = |random: &mut Random| match field {
                            "u" => json!(format!("u{}", random.below(300))),
                            "_key" => json!(format!("k{:03}", random.below(220))),
                            _ => random.of(&values).clone(),
                        };
                        let op = *random.of(&OPS);
                        let value = match op {
                            PredicateOp::Within => ranges(&mut random, value),
                            _ => value(&mut random),
                        };
                        is(field, op, value)
                    })
                    .collect();
                let label = || format!("{mode}, round {round}, {collection}: {filter:?}");
                let expected = scanned(&rows, &filter, None);
                let read = backend.list_documents_filtered(collection, &filter, None, None, None);
                assert_eq!(block(read).unwrap(), expected, "{}", label());
                let used = block(backend.filter_index(collection, &filter)).unwrap();
                let equal = |p: &FieldPredicate| p.op == PredicateOp::Eq;
                by_range += usize::from(used.is_some() && !filter.iter().any(equal));
                let within = |p: &FieldPredicate| p.op == PredicateOp::Within;
                by_ranges += usize::from(used.is_some() && filter.iter().all(within));

                let field = path(random.of(&FIELDS));
                let wanted = [Summary::Min(field.clone()), Summary::Max(field)];
                for wanted in wanted.iter().chain(&[Summary::Count]) {
                    let asked = std::slice::from_ref(wanted);
                    let told = block(backend.summarize(collection, &filter, asked)).unwrap();
                    if let Some(told) = told {
                        let expected = summed_up(&expected, wanted);
                        assert_eq!(told[0].value, expected, "{} {wanted:?}", label());
                        summaries += usize::from(filter.iter().any(within));
                    }
                }

                let limit = 1 + random.below(30);
                let found = sorted(backend, collection, &filter, &sort, limit);
                if let Some((first, _)) = found {
                    let mut expected = scanned(&rows, &filter, Some(&sort));
                    expected.truncate(limit);
                    assert_eq!(first, expected, "{} {sort:?} {limit}", label());
                    read_in_order += 1;
                }
            }
            write(backend, collection, &mut random, &values);
        }
    }
    assert!(read_in_order > 150, "{mode}: {read_in_order}");
    assert!(by_range > 50, "{mode}: {by_range}");
    assert!(by_ranges > 15, "{mode}: {by_ranges}");
    assert!(summaries > 50, "{mode}: {summaries}");
}

/// Several ranges of an index or of the keys are read from either end, and
/// the first or the last of them may have no document.
#[test]
fn ranges_are_read_from_either_end() {
    let backend = NativeBackend::new();
    block(backend.ensure_collection("c", CollectionType::Document)).unwrap();
    block(backend.ensure_index("c", &index(&["n"], false, false))).unwrap();
    let docs = (0..200).map(|n| json!({"_key": format!("k{n:03}"), "n": n}));
    backend.bulk_insert("c", docs.collect()).unwrap();
    let numbers = json!([{">=": -9, "<": 0}, {">=": 10, "<": 12}, {">": 50, "<=": 52}, {">": 900}]);
    let keys =
        json!([{"<": "a"}, {">=": "k010", "<": "k012"}, {">": "k050", "<=": "k052"}, {">": "z"}]);
    for (field, ranges) in [("n", numbers), ("_key", keys)] {
        let filter = [is(field, PredicateOp::Within, ranges)];
        for (descending, expected) in [(false, [10, 11, 51]), (true, [52, 51, 11])] {
            let (first, _) = sorted(&backend, "c", &filter, &by(&[field], descending), 3).unwrap();
            let first: Vec<_> = first.iter().map(|doc| doc["n"].clone()).collect();
            assert_eq!(json!(first), json!(expected), "{field}, {descending}");
        }
        let asked = [
            Summary::Min(path(field)),
            Summary::Max(path(field)),
            Summary::Count,
        ];
        let told = block(backend.summarize("c", &filter, &asked))
            .unwrap()
            .unwrap();
        let ends = match field {
            "n" => [json!(10), json!(52)],
            _ => [json!("k010"), json!("k052")],
        };
        let told: Vec<_> = told.into_iter().map(|told| told.value).collect();
        assert_eq!(told, [&ends[..], &[json!(4)]].concat(), "{field}");
    }
}

/// Up to four ranges, reversed and overlapping ones among them.
fn ranges(random: &mut Random, value: impl Fn(&mut Random) -> Value) -> Value {
    let ranges = (0..random.below(5)).map(|_| {
        let (low, high) = (value(random), value(random));
        let above = *random.of(&[">", ">="]);
        let below = *random.of(&["<", "<="]);
        match random.below(6) {
            0 => json!({ above: low }),
            1 => json!({ below: high }),
            _ => json!({ above: low, below: high }),
        }
    });
    ranges.collect()
}

/// What a result over these documents, in the order of their keys, is.
fn summed_up(rows: &[Value], wanted: &Summary) -> Value {
    let (field, better) = match wanted {
        Summary::Count => return json!(rows.len()),
        Summary::Min(field) => (field, std::cmp::Ordering::Less),
        Summary::Max(field) => (field, std::cmp::Ordering::Greater),
    };
    let values = rows.iter().map(|row| at(row, field));
    let values = values.filter(|value| !value.is_null());
    let best = values.reduce(|best, next| {
        let is_better = value_order(next, best) == better;
        if is_better { next } else { best }
    });
    best.cloned().unwrap_or(Value::Null)
}

/// One write of every kind.
fn write(backend: &NativeBackend, collection: &str, random: &mut Random, values: &[Value]) {
    let mut key = {
        let mut left: Vec<usize> = (0..200).collect();
        move |random: &mut Random| left.swap_remove(random.below(left.len()))
    };
    let name = |key: usize| format!("k{key:03}");
    // Each commits on its own.
    let at = key(random);
    block(backend.delete_document(collection, &name(at))).unwrap();
    let doc = document(random, values, at);
    block(backend.create_document(collection, doc)).unwrap();
    let patch = json!({"n": random.of(values), "p": {"q": random.of(values)}});
    block(backend.update_document(collection, &name(key(random)), patch)).unwrap();
    let at = key(random);
    let doc = document(random, values, at);
    block(backend.replace_document(collection, &name(at), doc)).unwrap();

    let gone = key(random);
    let changed = key(random);
    let mut ops = vec![
        BatchOp::Delete {
            collection: collection.into(),
            key: name(gone),
        },
        BatchOp::Update {
            collection: collection.into(),
            key: name(changed),
            merge: json!({"n": random.of(values), "g": random.of(values)}),
        },
        BatchOp::Update {
            collection: collection.into(),
            key: name(changed),
            merge: json!({"n": random.of(values)}),
        },
        BatchOp::Insert {
            collection: collection.into(),
            doc: document(random, values, gone),
        },
    ];
    for _ in 0..10 {
        let at = key(random);
        ops.push(BatchOp::Replace {
            collection: collection.into(),
            key: name(at),
            doc: document(random, values, at),
        });
    }
    block(backend.execute_batch(ops)).unwrap();
}

/// A thousand orders. `total` falls as the keys rise, in steps of ten equal
/// ones, and each of twenty customers has fifty.
fn orders(backend: &NativeBackend) {
    block(backend.ensure_collection("orders", CollectionType::Document)).unwrap();
    for def in [
        index(&["total"], false, false),
        index(&["customer", "total"], false, false),
        index(&["paid"], false, true),
        index(&["status"], false, false),
        index(&["embedding"], false, false),
        index(&["number"], true, false),
        index(&["side", "number"], true, false),
    ] {
        block(backend.ensure_index("orders", &def)).unwrap();
    }
    let doc = |n: usize| {
        json!({"_key": format!("o{n:03}"), "total": 99 - n / 10, "customer": format!("c{}", n % 20),
            "paid": n.is_multiple_of(2).then_some(n), "status": if n % 100 == 7 { "rare" } else { "open" },
            "side": if n.is_multiple_of(2) { "left" } else { "right" }, "embedding": [n, 1], "number": n, "tenth": n % 10 == 3})
    };
    backend
        .bulk_insert("orders", (0..1000).map(doc).collect())
        .unwrap();
}

fn keys(rows: &[Value]) -> String {
    let keys = rows.iter().map(|row| row["_key"].as_str().unwrap());
    keys.collect::<Vec<_>>().join(" ")
}

#[test]
fn a_sorted_read_reads_the_rows_it_returns() {
    use PredicateOp::{Eq, Ge, Gt, Lt};
    let none = Vec::new;
    let db = Database::new();
    for (mode, backend) in stores(&db) {
        orders(&backend);
        for (filter, sort, limit, index, expected) in [
            // Equal values come in key order in both directions.
            (none(), by(&["total"], false), 3, "total", "o990 o991 o992"),
            (none(), by(&["total"], true), 3, "total", "o000 o001 o002"),
            (none(), by(&["_key"], false), 2, "primary", "o000 o001"),
            (none(), by(&["_key"], true), 2, "primary", "o999 o998"),
            (none(), by(&["number"], true), 2, "number", "o999 o998"),
            (
                vec![is("total", Lt, json!(50))],
                by(&["total"], true),
                2,
                "total",
                "o500 o501",
            ),
            (
                vec![is("total", Gt, json!(50)), is("total", Lt, json!(52.5))],
                by(&["total"], false),
                11,
                "total",
                "o480 o481 o482 o483 o484 o485 o486 o487 o488 o489 o470",
            ),
            (
                vec![is("customer", Eq, json!("c7"))],
                by(&["total"], false),
                3,
                "customer_total",
                "o987 o967 o947",
            ),
            // What `==` fixes has no say in the order.
            (
                vec![is("customer", Eq, json!("c7"))],
                by(&["customer", "total"], true),
                2,
                "customer_total",
                "o007 o027",
            ),
            (
                none(),
                by(&["customer", "total"], false),
                2,
                "customer_total",
                "o980 o960",
            ),
            (
                vec![is("_key", Gt, json!("o500"))],
                by(&["_key"], false),
                2,
                "primary",
                "o501 o502",
            ),
            (
                vec![is("_key", Lt, json!("o500")), is("_key", Ge, json!("o499"))],
                by(&["_key"], true),
                5,
                "primary",
                "o499",
            ),
            // Of several bounds the narrowest count, in any order.
            (
                vec![
                    is("_key", Ge, json!("o499")),
                    is("_key", Ge, json!("o100")),
                    is("_key", Lt, json!("o501")),
                    is("_key", Lt, json!("o900")),
                ],
                by(&["_key"], true),
                5,
                "primary",
                "o500 o499",
            ),
            // Bounds that leave nothing between them.
            (
                vec![is("total", Gt, json!(60)), is("total", Lt, json!(40))],
                by(&["total"], true),
                3,
                "total",
                "",
            ),
            (
                vec![is("_key", Gt, json!("o6")), is("_key", Lt, json!("o4"))],
                by(&["_key"], true),
                3,
                "primary",
                "",
            ),
            // A sparse index has every document of a range.
            (
                vec![is("paid", Ge, json!(990))],
                by(&["paid"], true),
                2,
                "paid",
                "o998 o996",
            ),
        ] {
            let label = format!("{mode}: {filter:?} {sort:?}");
            // The first read builds the entries.
            sorted(&backend, "orders", &filter, &sort, limit).expect(&label);
            ROW_READS.set(0);
            let (rows, used) = sorted(&backend, "orders", &filter, &sort, limit).unwrap();
            assert_eq!(
                (keys(&rows).as_str(), used.as_str()),
                (expected, index),
                "{label}"
            );
            assert_eq!(ROW_READS.get(), rows.len(), "{label}");
        }
    }
}

#[test]
fn an_index_that_lacks_the_order_or_some_rows_is_not_read_for_a_sort() {
    use PredicateOp::{Eq, Ge, Ne};
    let db = Database::new();
    for (mode, backend) in stores(&db) {
        orders(&backend);
        // One that only a store of an earlier version can have.
        let marker = index(&["_vector"], false, false);
        let mut state = backend.write_state().unwrap();
        state.indexes.get_mut("orders").unwrap().push(marker);
        drop(state);
        for (filter, sort) in [
            (vec![], by(&["side"], false)),
            // Documents without the field are not in a sparse index.
            (vec![], by(&["paid"], false)),
            // Vectors are left out of reads, so a sort sees no value there.
            (vec![], by(&["embedding"], false)),
            // What a read shows of one is not in the stored document.
            (vec![], by(&["_vector"], false)),
            // Of equal customers the key decides, not the total.
            (vec![], by(&["customer"], false)),
            (vec![], by(&["total", "customer"], false)),
            (vec![], by(&["total", "_key"], false)),
            (vec![is("customer", Ge, json!("c1"))], by(&["side"], false)),
            // Ten documents are read and sorted sooner than found in order.
            (vec![is("status", Eq, json!("rare"))], by(&["total"], false)),
            (
                vec![is("_key", PredicateOp::In, json!(["o001", "o002"]))],
                by(&["total"], false),
            ),
        ] {
            ROW_READS.set(0);
            let found = sorted(&backend, "orders", &filter, &sort, 5);
            assert!(found.is_none(), "{mode}: {filter:?} {sort:?}");
            assert_eq!(ROW_READS.get(), 0, "{mode}: {filter:?} {sort:?}");
        }
        // More rows than single reads are worth.
        let most = lookup_allowance(1000);
        let total = by(&["total"], false);
        assert!(sorted(&backend, "orders", &[], &total, most).is_some());
        ROW_READS.set(0);
        assert!(sorted(&backend, "orders", &[], &total, most + 1).is_none());
        assert_eq!(ROW_READS.get(), 0, "{mode}");
        // A filter that keeps every second row is applied on the way.
        let left = [is("side", Eq, json!("left"))];
        let (rows, _) = sorted(&backend, "orders", &left, &total, 5).unwrap();
        assert_eq!(keys(&rows), "o990 o992 o994 o996 o998", "{mode}");
        assert!(ROW_READS.get() <= 10, "{mode}: {}", ROW_READS.get());
        // An index that finds too many of them to sort does not matter.
        let open = [is("status", Eq, json!("open"))];
        let (rows, used) = sorted(&backend, "orders", &open, &total, 5).unwrap();
        assert_eq!(used, "total", "{mode}");
        assert_eq!(keys(&rows), "o990 o991 o992 o993 o994", "{mode}");
        // Further on than a paged read looks at first.
        let tenth = [is("tenth", Eq, json!(true))];
        let (rows, _) = sorted(&backend, "orders", &tenth, &total, 5).unwrap();
        assert_eq!(keys(&rows), "o993 o983 o973 o963 o953", "{mode}");
        // One that keeps none is given up before it costs a scan.
        ROW_READS.set(0);
        let neither = [
            is("side", Ne, json!("left")),
            is("side", Ne, json!("right")),
        ];
        assert!(sorted(&backend, "orders", &neither, &total, 5).is_none());
        assert!(
            ROW_READS.get() <= most / 8 + 1,
            "{mode}: {}",
            ROW_READS.get()
        );
    }
}

#[test]
fn a_range_reads_the_documents_it_names_or_the_collection() {
    use PredicateOp::{Eq, Ge, Gt, Le, Lt, Ne};
    let db = Database::new();
    for (mode, backend) in stores(&db) {
        orders(&backend);
        for (filter, index, rows) in [
            (vec![is("total", Ge, json!(90))], Some("total"), 100),
            (vec![is("total", Gt, json!(97.5))], Some("total"), 20),
            (vec![is("total", Lt, json!(0))], Some("total"), 0),
            (vec![is("total", Le, json!(0))], Some("total"), 10),
            // No order between a number and a text.
            (vec![is("total", Gt, json!("a"))], Some("total"), 0),
            (
                vec![is("total", Gt, json!(40)), is("total", Lt, json!(43))],
                Some("total"),
                20,
            ),
            (
                vec![is("total", Gt, json!(43)), is("total", Lt, json!(40))],
                Some("total"),
                0,
            ),
            (
                vec![is("total", Gt, json!(43)), is("total", Lt, json!("z"))],
                Some("total"),
                0,
            ),
            // An eighth of the documents is the most that is looked up.
            (vec![is("total", Ge, json!(88))], Some("total"), 120),
            (vec![is("total", Ge, json!(87))], None, 130),
            (vec![is("paid", Lt, json!(9))], Some("paid"), 5),
            (vec![is("number", Lt, json!(9))], Some("number"), 9),
            (vec![is("_key", Ge, json!("o990"))], Some("primary"), 10),
            (vec![is("_key", Ge, json!("o100"))], None, 900),
            (vec![is("_key", Gt, json!(5))], Some("primary"), 0),
            (
                vec![is("customer", Eq, json!("c3")), is("total", Lt, json!(10))],
                Some("customer_total"),
                5,
            ),
            // The narrowest of two ranges.
            (
                vec![is("total", Ge, json!(90)), is("number", Lt, json!(5))],
                Some("number"),
                5,
            ),
            (
                vec![is("number", Lt, json!(90)), is("total", Ge, json!(98))],
                Some("total"),
                20,
            ),
            // The narrower of an equality and a range.
            (
                vec![is("status", Eq, json!("open")), is("total", Lt, json!(1))],
                Some("total"),
                10,
            ),
            (
                vec![is("status", Eq, json!("rare")), is("total", Lt, json!(12))],
                Some("status"),
                1,
            ),
            (vec![is("total", Ne, json!(5))], None, 990),
            (vec![is("total", Gt, json!(null))], None, 0),
            (vec![is("side", Gt, json!("m"))], None, 500),
            (vec![is("embedding", Gt, json!(1))], None, 0),
        ] {
            let label = format!("{mode}: {filter:?}");
            let read = backend.list_documents_filtered("orders", &filter, None, None, None);
            let found = block(read).unwrap();
            assert_eq!(found.len(), rows, "{label}");
            assert_eq!(
                found,
                scanned(&all(&backend, "orders"), &filter, None),
                "{label}"
            );
            let used = block(backend.filter_index("orders", &filter)).unwrap();
            assert_eq!(used.map(|by| by.index).as_deref(), index, "{label}");
        }
    }
}

/// The values of other kinds are not read and left out: they are not in it.
#[test]
fn a_range_has_the_values_of_its_own_kind() {
    use PredicateOp::{Ge, Gt, Le, Lt};
    let db = Database::new();
    for (mode, backend) in stores(&db) {
        block(backend.ensure_index("kinds", &index(&["v"], false, false))).unwrap();
        let kinds = [
            json!(null),
            json!(true),
            json!(5),
            json!("5"),
            json!([5]),
            json!({"5": 5}),
        ];
        let rows = (0..60).map(|n| json!({"_key": format!("k{n:02}"), "v": kinds[n / 10]}));
        backend.bulk_insert("kinds", rows.collect()).unwrap();
        for (op, value, first) in [
            (Gt, json!(4), "k20"),
            (Ge, json!(5), "k20"),
            (Lt, json!(6), "k20"),
            (Le, json!(5), "k20"),
            (Gt, json!(""), "k30"),
            (Le, json!("5"), "k30"),
        ] {
            let filter = [is("v", op, value)];
            for descending in [false, true] {
                // The first one builds the entries.
                for limit in [3, 11] {
                    ROW_READS.set(0);
                    let found = sorted(&backend, "kinds", &filter, &by(&["v"], descending), limit);
                    let (rows, _) = found.unwrap();
                    let label = format!("{mode}: {filter:?} {descending} {limit}");
                    assert_eq!(rows.len(), limit.min(10), "{label}");
                    assert_eq!(rows[0]["_key"], first, "{label}");
                    assert_eq!(ROW_READS.get(), rows.len(), "{label}");
                }
            }
            ROW_READS.set(0);
            let listed = backend.list_documents_filtered_impl("kinds", &filter, None, None, None);
            assert_eq!(listed.unwrap().len(), 10, "{mode}: {filter:?}");
            assert_eq!(ROW_READS.get(), 10, "{mode}: {filter:?}");
        }
    }
}

#[test]
fn a_page_of_fields_is_what_a_scan_gives() {
    let db = Database::new();
    for (mode, backend) in stores(&db) {
        orders(&backend);
        let fields = ["side".to_string(), "none".to_string()];
        let sort = by(&["total"], true);
        let read = backend.list_documents_sorted("orders", &[], &sort, Some(&fields), 2);
        let found = block(read).unwrap().unwrap();
        let whole = scanned(&all(&backend, "orders"), &[], Some(&sort));
        let expected: Vec<Value> = whole[..2]
            .iter()
            .map(|doc| project_fields(doc, &fields))
            .collect();
        assert_eq!(found.documents, expected, "{mode}");
        let by = IndexLookup {
            index: "total".into(),
            field: "total".into(),
        };
        assert_eq!(found.by, by, "{mode}");
    }
}

#[test]
fn a_dropped_index_or_collection_is_forgotten() {
    let db = Database::new();
    let total = by(&["total"], false);
    for (mode, backend) in stores(&db) {
        orders(&backend);
        let first = |backend: &NativeBackend| sorted(backend, "orders", &[], &total, 1);
        assert_eq!(keys(&first(&backend).unwrap().0), "o990", "{mode}");
        block(backend.drop_index("orders", "total")).unwrap();
        assert!(first(&backend).is_none(), "{mode}");
        // Written while no index kept them in order.
        let late = json!({"_key": "late", "total": -1, "number": -1});
        block(backend.create_document("orders", late)).unwrap();
        block(backend.ensure_index("orders", &index(&["total"], false, false))).unwrap();
        assert_eq!(keys(&first(&backend).unwrap().0), "late", "{mode}");

        block(backend.drop_collection("orders")).unwrap();
        assert!(first(&backend).is_none(), "{mode}");
        block(backend.ensure_index("orders", &index(&["total"], false, false))).unwrap();
        assert_eq!(first(&backend).unwrap().0, [] as [Value; 0], "{mode}");
        let only = json!({"_key": "only", "total": 5});
        block(backend.create_document("orders", only)).unwrap();
        assert_eq!(keys(&first(&backend).unwrap().0), "only", "{mode}");
    }
}

#[test]
fn edges_are_read_in_order_too() {
    let db = Database::new();
    for (mode, backend) in stores(&db) {
        block(backend.ensure_collection("cites", CollectionType::Edge)).unwrap();
        block(backend.ensure_index("cites", &index(&["at"], false, false))).unwrap();
        let edge = |key: usize, at: usize| {
            json!({"_key": format!("e{key}"), "_from": "v/a", "_to": "v/b",
                "relation_type": format!("r{key}"), "at": at})
        };
        let moved = |at: usize| {
            let at = json!({"at": at});
            block(backend.upsert_edge("cites", "v/a", "v/b", "r1", at)).unwrap();
        };
        let last = |backend: &NativeBackend| {
            let sort = by(&["at"], true);
            let (rows, used) = sorted(backend, "cites", &[], &sort, 2).unwrap();
            assert_eq!(used, "at");
            keys(&rows)
        };
        for key in 0..5 {
            block(backend.create_edge("cites", edge(key, key))).unwrap();
        }
        assert_eq!(last(&backend), "e4 e3", "{mode}");
        moved(9);
        assert_eq!(last(&backend), "e1 e4", "{mode}");
        moved(0);
        block(backend.create_edge("cites", edge(7, 7))).unwrap();
        block(backend.delete_document("cites", "e4")).unwrap();
        assert_eq!(last(&backend), "e7 e3", "{mode}");
    }
}

#[test]
fn what_can_be_read_in_order_is_told_without_the_values() {
    use PredicateOp::{Eq, Ge, Ne};
    use cognigraph_core::ComparedField;
    let backend = NativeBackend::new();
    orders(&backend);
    let told = |filter: &[(&str, PredicateOp)], sort: Option<&SortOrder>| {
        let filter: Vec<ComparedField> = filter
            .iter()
            .map(|&(field, op)| ComparedField {
                path: path(field),
                op,
            })
            .collect();
        block(backend.ordered_index("orders", &filter, sort))
            .unwrap()
            .map(|found| (found.by.index, found.by.field, found.answers))
    };
    let some = |index: &str, field: &str, answers| Some((index.into(), field.into(), answers));
    let total = by(&["total"], true);
    assert_eq!(told(&[], None), None);
    assert_eq!(told(&[], Some(&total)), some("total", "total", 0));
    assert_eq!(told(&[("total", Ge)], None), some("total", "total", 1));
    assert_eq!(told(&[("side", Ge)], None), None);
    assert_eq!(told(&[("total", Ne)], None), None);
    assert_eq!(
        told(&[("customer", Eq)], Some(&total)),
        some("customer_total", "customer, total", 1)
    );
    assert_eq!(
        told(&[("side", Eq)], Some(&total)),
        some("total", "total", 0)
    );
    assert_eq!(told(&[], Some(&by(&["paid"], true))), None);
    assert_eq!(
        told(&[("paid", Ge)], Some(&by(&["paid"], true))),
        some("paid", "paid", 1)
    );
    // A unique index over several fields is not read.
    let side = by(&["number"], false);
    assert_eq!(
        told(&[("side", Eq)], Some(&side)),
        some("number", "number", 0)
    );
    let key = by(&["_key"], false);
    assert_eq!(
        told(&[("_key", Ge)], Some(&key)),
        some("primary", "_key", 1)
    );
    assert_eq!(told(&[("_key", Ge)], None), some("primary", "_key", 1));
    assert_eq!(
        block(backend.ordered_index("none", &[], Some(&key))).unwrap(),
        None
    );
    // Telling builds nothing.
    assert!(backend.read_state().unwrap().ordered.is_empty());
}

#[test]
fn an_import_a_bulk_insert_and_a_reopened_store_keep_the_order() {
    let db = Database::new();
    let last = by(&["total"], true);
    let first = |backend: &NativeBackend| {
        let (rows, _) = sorted(backend, "orders", &[], &last, 2).unwrap();
        keys(&rows)
    };
    for (mode, backend) in stores(&db) {
        orders(&backend);
        assert_eq!(first(&backend), "o000 o001", "{mode}");
        let more = json!({"_key": "bulk", "total": 200, "number": 2000});
        backend.bulk_insert("orders", vec![more]).unwrap();
        assert_eq!(first(&backend), "bulk o000", "{mode}");
        // One document is new, one has another value and one is as it was.
        let snapshot = json!({"collections": {"orders": {"type": "document", "documents": {
            "import": {"total": 300, "number": 3000},
            "bulk": {"total": 1, "number": 2000},
            "o000": {"total": 99, "number": 0},
        }}}});
        block(backend.import_snapshot(&snapshot)).unwrap();
        assert_eq!(first(&backend), "import o000", "{mode}");
    }
    for (mode, backend) in stores(&db) {
        // What was in memory only is gone.
        if mode != "memory" {
            assert_eq!(first(&backend), "import o000", "{mode}");
        }
    }
}
