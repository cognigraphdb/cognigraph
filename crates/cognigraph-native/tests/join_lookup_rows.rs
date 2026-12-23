//! A join answered by lookups returns the rows, in the order, of one that
//! reads both collections whole, whatever the keys are. The in-memory engine
//! reads them whole; random collections are asked the same queries of both.

use std::collections::{HashMap, HashSet};

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::NativeBackend;
use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

/// A fixed sequence, so a failure can be run again.
struct Random(u64);
impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % n as u64) as usize
    }
}

/// Values that are equal in different spellings, and near ones that are not.
/// `None` leaves the field out. `plain` keeps to the values an index names.
fn key(random: &mut Random, plain: bool) -> Option<Value> {
    let named = [
        json!(7),
        json!(7.0),
        json!("7"),
        json!(0),
        json!(-0.0),
        json!(0.5),
        json!(true),
        json!(false),
        json!(""),
        json!("ä"),
        json!(9_007_199_254_740_992_u64),
        json!(9_007_199_254_740_992.0),
        json!(9_007_199_254_740_993_u64),
        json!(-3),
        json!("k1"),
        json!("k2"),
        json!("k3"),
        json!("k4"),
    ];
    let other = [
        Some(json!(null)),
        None,
        Some(json!([7])),
        Some(json!([7.0])),
        Some(json!({"a": 1})),
        Some(json!([])),
    ];
    if plain || random.below(12) > 0 {
        Some(named[random.below(named.len())].clone())
    } else {
        other[random.below(other.len())].clone()
    }
}

fn rows(random: &mut Random, prefix: &str, count: usize, plain: bool) -> Vec<Value> {
    (0..count)
        .map(|i| {
            let mut row = json!({"_key": format!("{prefix}{i:04}"), "_id": format!("{prefix}/{prefix}{i:04}"), "n": i, "g": random.below(5)});
            if let Some(key) = key(random, plain) {
                row["k"] = key;
            }
            if let Some(key) = key(random, plain) {
                row["m"] = json!({"k": key});
            }
            row["list"] = (0..random.below(4))
                .filter_map(|_| key(random, plain))
                .collect();
            row
        })
        .collect()
}

const QUERIES: [&str; 16] = [
    "FOR a IN a FOR b IN b FILTER b.k == a.k RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER b.k == a.k RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER a.k == b.k AND b.g == a.g RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER b.m.k == a.m.k AND b.n > 3 RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER b.k IN a.list RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR x IN a.list FOR b IN b FILTER b.k == x RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n * 2 + a.g < 30 AND a.g != 1 FOR b IN b FILTER b.k == a.k RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few LET bs = (FOR b IN b FILTER b.k == a.k RETURN b.n) RETURN [a.n, bs]",
    "FOR a IN a LET bs = (FOR b IN b FILTER b.k == a.k RETURN b.n) SORT a.g, a.n LIMIT @few RETURN [a.n, bs]",
    "FOR p IN a FILTER p.n < @few FOR q IN b FILTER q.k == p.k FOR r IN a FILTER r.k == q.m.k RETURN [p.n, q.n, r.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER b.k == a.k COLLECT g = a.g WITH COUNT INTO c RETURN [g, c]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER b.k == (a.g > 2 ? a.k : a.m.k) RETURN [a.n, b.n]",
    "FOR x IN @values FOR b IN b FILTER b.k == x RETURN b.n",
    "FOR b IN b FILTER b.k IN @values RETURN b.n",
    "FOR b IN b FILTER b.k == 7 OR b.k == \"k1\" OR b.k == null RETURN b.n",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER b.k == a.k AND b.k == a.m.k RETURN [a.n, b.n]",
];

/// `answered` collects the queries that gave rows.
async fn compare(
    (seed, outer, inner): (u64, usize, usize),
    plain: bool,
    indexed: bool,
    answered: &mut HashSet<&'static str>,
) {
    let mut random = Random(seed);
    let a = rows(&mut random, "a", outer, plain);
    let b = rows(&mut random, "b", inner, plain);
    let backend = NativeBackend::new();
    for (name, rows) in [("a", &a), ("b", &b)] {
        backend
            .ensure_collection(name, CollectionType::Document)
            .await
            .unwrap();
        for field in ["k", "m.k", "g"] {
            let def = IndexDef {
                index_type: IndexType::Persistent,
                fields: vec![field.to_string()],
                unique: false,
                sparse: seed.is_multiple_of(2),
                name: None,
            };
            if indexed {
                backend.ensure_index(name, &def).await.unwrap();
            }
        }
        backend.bulk_insert(name, rows.clone()).unwrap();
    }
    let data = InMemoryDataset::new()
        .with_collection("a", a)
        .with_collection("b", b);
    for query in QUERIES {
        for few in [0, 1, 3, 17, 60] {
            let mut binds: HashMap<String, Value> = HashMap::new();
            if query.contains("@few") {
                binds.insert("few".into(), json!(few));
            } else if few > 1 && !query.contains("@values") {
                continue;
            }
            if query.contains("@values") {
                let values: Vec<Value> = (0..few).filter_map(|_| key(&mut random, plain)).collect();
                binds.insert("values".into(), json!(values));
            }
            let expected = parse_and_execute(query, &data, &binds);
            let found = backend.query(query, binds.clone()).await;
            match (expected, found) {
                (Ok(expected), Ok(found)) => {
                    assert_eq!(
                        json!(found).to_string(),
                        json!(expected).to_string(),
                        "seed {seed}, {outer} x {inner}, indexed {indexed}: {query} {binds:?}"
                    );
                    if !found.is_empty() {
                        answered.insert(query);
                    }
                }
                // `LIMIT 0` and the like are refused by both.
                (expected, found) => assert_eq!(
                    expected.is_err(),
                    found.is_err(),
                    "seed {seed}: {query} {binds:?}: {expected:?} {found:?}"
                ),
            }
        }
    }
}

#[tokio::test]
async fn lookups_and_scans_return_the_same_rows() {
    let mut answered = HashSet::new();
    for seed in 0..12 {
        for (outer, inner) in [(30, 300), (120, 120), (80, 5), (0, 40), (40, 0)] {
            for plain in [true, false] {
                let size = (seed, outer, inner);
                compare(size, plain, seed % 3 != 2, &mut answered).await;
            }
        }
    }
    // Two engines that refuse a query agree without comparing anything.
    for query in QUERIES {
        assert!(answered.contains(query), "never gave a row: {query}");
    }
}
