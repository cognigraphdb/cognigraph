//! What reading the text of a query costs, without running it: the parser
//! alone, and the parser with validation and planning.
//!
//! Run: cargo bench -p cognigraph-query --bench parse [-- part of a name]
//! Median of 40 batches over a fixed text, in microseconds.

use std::hint::black_box;
use std::time::Instant;

use cognigraph_query::{parse_and_plan, parse_query};

const BATCHES: usize = 40;
const PER_BATCH: usize = 500;

const QUERIES: [(&str, &str); 9] = [
    ("constant", "RETURN 1"),
    (
        "point read",
        r#"FOR p IN d FILTER p._key == "k77" RETURN p.name"#,
    ),
    (
        "point read, bound",
        "FOR p IN d FILTER p._key == @key RETURN p.name",
    ),
    (
        "sorted page",
        "FOR p IN d FILTER p.cat == @cat AND p.score >= @min SORT p.score DESC LIMIT 10 \
         RETURN { id: p._id, name: p.name, score: p.score }",
    ),
    (
        "traversal",
        "FOR v, e, p IN 1..3 OUTBOUND @start links FILTER e.confidence >= 0.5 \
         RETURN { v: v._id, path: p.vertices[*]._id }",
    ),
    (
        "join with a subquery",
        "FOR o IN orders FILTER o.total > 100 FOR c IN customers FILTER c._id == o.customer \
         LET lines = (FOR l IN lines FILTER l.order == o._id RETURN l.price) \
         RETURN { customer: c.name, count: LENGTH(lines), most: MAX(lines) }",
    ),
    (
        "grouping",
        "FOR o IN orders COLLECT day = DATE_DAY(o.at), city = o.address.city \
         AGGREGATE sum = SUM(o.total), n = COUNT(o) SORT sum DESC RETURN { day, city, sum, n }",
    ),
    (
        "update",
        "FOR d IN docs FILTER d.state == \"old\" UPDATE d._key WITH { state: \"new\", n: d.n + 1 } \
         IN docs RETURN NEW._key",
    ),
    (
        "insert",
        r#"INSERT { _key: @key, name: @name, tags: ["a", "b"], at: NOW() } INTO docs"#,
    ),
];

fn microseconds(work: impl Fn()) -> f64 {
    let batch = || {
        let started = Instant::now();
        for _ in 0..PER_BATCH {
            work();
        }
        started.elapsed().as_secs_f64() * 1e6 / PER_BATCH as f64
    };
    batch();
    let mut samples: Vec<f64> = (0..BATCHES).map(|_| batch()).collect();
    samples.sort_by(f64::total_cmp);
    samples[BATCHES / 2]
}

fn main() {
    let named = std::env::args().skip(1).find(|arg| !arg.starts_with('-'));
    println!(
        "{:<22} {:>6} {:>8} {:>8}",
        "query", "bytes", "parse", "+ plan"
    );
    for (name, text) in QUERIES {
        if named
            .as_ref()
            .is_some_and(|named| !name.contains(named.as_str()))
        {
            continue;
        }
        let parse = microseconds(|| drop(black_box(parse_query(black_box(text))).unwrap()));
        let plan = microseconds(|| drop(black_box(parse_and_plan(black_box(text))).unwrap()));
        println!("{name:<22} {:>6} {parse:>8.2} {plan:>8.2}", text.len());
    }
}
