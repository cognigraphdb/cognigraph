//! A join on bounds returns the rows, in the order, of one that tests every
//! pair, whatever the bounds are. The same condition compared with `true` is
//! one that nothing but the `FILTER` can use, so each query is asked both
//! ways, of the backend and of the in-memory engine.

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

    /// A number or a text, and one in fifteen of another kind or none.
    fn value(&mut self) -> Option<Value> {
        let odd = [
            Some(json!(null)),
            None,
            Some(json!(true)),
            Some(json!([3])),
            Some(json!({"a": 1})),
        ];
        match self.below(15) {
            0 => odd[self.below(odd.len())].clone(),
            1 => Some(json!(9_007_199_254_740_992_u64 + self.below(3) as u64)),
            2 => Some(json!(9_007_199_254_740_992.0)),
            3 => Some(json!(-0.0)),
            4..=8 => Some(json!(self.below(40))),
            9 => Some(json!(self.below(40) as f64)),
            10 | 11 => Some(json!(self.below(80) as f64 / 2.0)),
            _ => Some(json!(format!("t{:02}", self.below(40)))),
        }
    }

    /// Often a little more than `low`, sometimes less, sometimes anything.
    fn after(&mut self, low: Option<&Value>) -> Option<Value> {
        match low {
            Some(Value::Number(low)) if self.below(5) > 0 => {
                let low = low.as_f64().unwrap();
                Some(json!(low + self.below(8) as f64 - 1.0))
            }
            Some(Value::String(low)) if self.below(5) > 0 => {
                let low: usize = low[1..].parse().unwrap();
                Some(json!(format!("t{:02}", low + self.below(8))))
            }
            _ => self.value(),
        }
    }
}

fn rows(random: &mut Random, name: &str, count: usize) -> Vec<Value> {
    let row = |i| {
        let key = format!("{name}{i:04}");
        let mut row = json!({"_key": key, "_id": format!("{name}/{key}"), "n": i,
            "g": random.below(4), "last": format!("b{:04}", i + random.below(6))});
        let low = random.value();
        let high = random.after(low.as_ref());
        for (field, value) in [("low", low), ("high", high), ("k", random.value())] {
            if let Some(value) = value {
                row[field] = value;
            }
        }
        if let Some(value) = random.value() {
            row["m"] = json!({ "k": value });
        }
        let spans = (0..random.below(3)).map(|_| {
            let low = random.value();
            let high = random.after(low.as_ref());
            json!([low, high])
        });
        row["spans"] = spans.collect();
        row
    };
    (0..count).map(row).collect()
}

/// `«…»` is a condition on the bounds of a row.
const QUERIES: [&str; 21] = [
    "FOR a IN a FOR b IN b FILTER «b.k >= a.low» AND «b.k < a.high» RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER «b.k >= a.low» AND «b.k < a.high» RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER «a.low < b.k» AND «a.high >= b.k» RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER «b.k > a.low» RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER «b.k <= a.low» RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER «b.m.k >= a.low» AND «b.m.k <= a.high» RETURN [a.n, b.n]",
    // The other way round: the bounds are the documents'.
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER «b.low <= a.k» AND «b.high > a.k» RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER «b._key >= a._key» AND «b._key <= a.last» RETURN [a.n, b.n]",
    r#"FOR a IN a FILTER a.n < @few FOR b IN b FILTER «b._key >= CONCAT("b", SUBSTRING(a._key, 1))» AND «b._key < a.last» RETURN [a.n, b.n]"#,
    // More conditions: on another field, on the same, on the row.
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER b.g == 2 AND «b.k >= a.low» AND «b.k < a.high» RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER b.g == a.g AND «b.k >= a.low» RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER b.k > 5 AND b.k <= 30 AND «b.k >= a.low» AND «b.k < a.high» RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER «b.k >= a.low» AND «b.k < a.high» AND «b.k > a.k» AND a.g != 1 RETURN [a.n, b.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER «b.k >= a.low» AND «b.k < a.high» OR b.n == 1 RETURN [a.n, b.n]",
    // Rows from lists and other sources.
    "FOR a IN a FILTER a.n < @few FOR s IN a.spans FOR b IN b FILTER «b.k >= s[0]» AND «b.k <= s[1]» RETURN [a.n, s, b.n]",
    "FOR p IN a FILTER p.n < @few FOR q IN b FILTER q.g == p.g AND q.n < 40 FOR r IN a FILTER «r.k >= q.low» AND «r.k < p.high» RETURN [p.n, q.n, r.n]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER «b.k >= (a.g > 2 ? a.k : a.m.k)» RETURN [a.n, b.n]",
    // Once for each row.
    "FOR a IN a FILTER a.n < @few LET bs = (FOR b IN b FILTER «b.k >= a.low» AND «b.k < a.high» RETURN b.n) RETURN [a.n, bs]",
    "FOR a IN a LET bs = (FOR b IN b FILTER «b.k >= a.low» AND «b.k < a.high» RETURN b.n) SORT a.g, a.n LIMIT @few RETURN [a.n, bs]",
    "FOR a IN a FILTER a.n < @few LET top = (FOR b IN b FILTER «b.k >= a.low» AND «b.k < a.high» SORT b.k DESC, b.n LIMIT 3 RETURN b.n) RETURN [a.n, top]",
    "FOR a IN a FILTER a.n < @few FOR b IN b FILTER «b.k >= a.low» AND «b.k < a.high» COLLECT g = a.g AGGREGATE most = MAX(b.n) WITH COUNT INTO c RETURN [g, most, c]",
];

/// The indexes of a case: none, one for each field, one with the field after
/// another.
fn indexes(seed: u64) -> Vec<IndexDef> {
    let fields: &[&[&str]] = match seed % 3 {
        0 => &[],
        1 => &[&["k"], &["m.k"], &["low"], &["high"], &["g"]],
        _ => &[&["g", "k"], &["g"], &["low", "k"]],
    };
    let def = |fields: &&[&str]| IndexDef {
        index_type: IndexType::Persistent,
        fields: fields.iter().map(ToString::to_string).collect(),
        unique: false,
        sparse: seed.is_multiple_of(2),
        name: None,
    };
    fields.iter().map(def).collect()
}

/// `answered` collects the queries that gave rows.
async fn compare(seed: u64, outer: usize, inner: usize, answered: &mut HashSet<&'static str>) {
    let mut random = Random(seed);
    let a = rows(&mut random, "a", outer);
    let b = rows(&mut random, "b", inner);
    let backend = NativeBackend::new();
    for (name, rows) in [("a", &a), ("b", &b)] {
        backend
            .ensure_collection(name, CollectionType::Document)
            .await
            .unwrap();
        for def in indexes(seed) {
            backend.ensure_index(name, &def).await.unwrap();
        }
        backend.bulk_insert(name, rows.clone()).unwrap();
    }
    let data = InMemoryDataset::new()
        .with_collection("a", a)
        .with_collection("b", b);
    for query in QUERIES {
        for few in [1, 3, 7, 40] {
            let binds = if query.contains("@few") {
                HashMap::from([("few".to_string(), json!(few))])
            } else if few == 1 {
                HashMap::new()
            } else {
                continue;
            };
            let every_pair = query.replace('«', "((").replace('»', ") == true)");
            let joined = query.replace(['«', '»'], "");
            let expected = parse_and_execute(&every_pair, &data, &binds).unwrap();
            let case = || format!("seed {seed}, {outer} x {inner}: {joined} {binds:?}");
            let same = |found: Vec<Value>, by: &str| {
                let (found, expected) = (json!(found).to_string(), json!(expected).to_string());
                assert_eq!(found, expected, "{by}, {}", case());
            };
            same(
                parse_and_execute(&joined, &data, &binds).unwrap(),
                "in memory",
            );
            for (query, by) in [(&joined, "backend"), (&every_pair, "every pair")] {
                let found = backend.query(query, binds.clone()).await;
                same(found.unwrap_or_else(|e| panic!("{}: {e}", case())), by);
            }
            if !expected.is_empty() {
                answered.insert(query);
            }
        }
    }
}

#[tokio::test]
async fn bounds_and_every_pair_return_the_same_rows() {
    let mut answered = HashSet::new();
    for seed in 0..12 {
        for (outer, inner) in [(20, 200), (50, 50), (40, 5), (0, 20), (20, 0)] {
            compare(seed, outer, inner, &mut answered).await;
        }
    }
    // Two forms that find nothing agree without comparing anything.
    for query in QUERIES {
        assert!(answered.contains(query), "never gave a row: {query}");
    }
}
