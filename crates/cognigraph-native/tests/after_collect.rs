//! What follows a `COLLECT` on a real store. A condition on a group is never
//! handed to the store as a condition on the documents, whatever the names,
//! and what a clause after the `COLLECT` reads from the store is read.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::NativeBackend;
use cognigraph_query::{
    ExecutionBudget, ExecutionError, InMemoryDataset, QueryMode, parse_and_execute,
    parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

const TEAMS: i64 = 40;

fn people() -> Vec<Value> {
    (0..400)
        .map(|i| {
            json!({"_key": format!("p{i:03}"), "_id": format!("people/p{i:03}"),
                   "team": format!("t{:02}", i % TEAMS), "size": i % 7, "n": i})
        })
        .collect()
}

fn teams() -> Vec<Value> {
    (0..TEAMS)
        .map(|i| {
            json!({"_key": format!("t{i:02}"), "_id": format!("teams/t{i:02}"),
                   "size": i % 5, "lead": format!("people/p{i:03}"), "n": i})
        })
        .collect()
}

fn links() -> Vec<Value> {
    (0..TEAMS)
        .map(|i| {
            json!({"_key": format!("l{i:02}"), "_id": format!("links/l{i:02}"),
                   "_from": format!("teams/t{i:02}"), "_to": format!("people/p{i:03}"),
                   "relation_type": "led_by", "confidence": if i % 2 == 0 { 0.9 } else { 0.4 }})
        })
        .collect()
}

async fn seeded() -> NativeBackend {
    let backend = NativeBackend::new();
    for (name, kind, docs) in [
        ("people", CollectionType::Document, people()),
        ("teams", CollectionType::Document, teams()),
        ("links", CollectionType::Edge, links()),
    ] {
        backend.ensure_collection(name, kind).await.unwrap();
        backend.bulk_insert(name, docs).unwrap();
    }
    for (collection, field) in [("people", "size"), ("people", "team"), ("teams", "n")] {
        let index = IndexDef {
            index_type: IndexType::Persistent,
            fields: vec![field.to_string()],
            unique: false,
            sparse: false,
            name: Some(format!("by_{field}")),
        };
        backend.ensure_index(collection, &index).await.unwrap();
    }
    backend
}

fn dataset() -> InMemoryDataset {
    InMemoryDataset::new()
        .with_collection("people", people())
        .with_collection("teams", teams())
        .with_collection("links", links())
}

async fn run(backend: &NativeBackend, query: &str) -> Vec<Value> {
    backend
        .query(query, HashMap::new())
        .await
        .unwrap_or_else(|e| panic!("{query}: {e}"))
}

/// The same rows from the store and from the reference engine, and how many.
async fn same_rows(backend: &NativeBackend, query: &str) -> usize {
    let mut found = run(backend, query).await;
    let mut expected = parse_and_execute(query, &dataset(), &HashMap::new())
        .unwrap_or_else(|e| panic!("{query}: {e}"));
    for rows in [&mut found, &mut expected] {
        rows.sort_by_key(ToString::to_string);
    }
    assert_eq!(found, expected, "{query}");
    found.len()
}

#[tokio::test]
async fn a_condition_on_a_group_never_narrows_what_is_read() {
    let backend = seeded().await;
    for (query, rows) in [
        // Groups under the name of the documents, with a field they have too.
        (
            "FOR d IN people COLLECT d = { size: d.n < 10 ? 3 : 0 } WITH COUNT INTO n \
             FILTER d.size == 3 RETURN n",
            1,
        ),
        (
            "FOR d IN people COLLECT d = { size: d.team } FILTER d.size IN [\"t01\", \"t02\"] RETURN d",
            2,
        ),
        (
            "FOR d IN people COLLECT t = d.team LET d = { size: 99 } FILTER d.size == 99 RETURN t",
            40,
        ),
        // Two groups are compared, not a document with a value to look up.
        (
            "FOR t IN [1, 2] FOR p IN people \
             COLLECT p = { size: p.n < 5 ? 1 : 3 }, t = t WITH COUNT INTO n \
             FILTER p.size == t AND n == 5 RETURN [t, n]",
            1,
        ),
        // The later condition reads a group, not the row it is named after.
        (
            "FOR t IN teams FILTER t.n < 3 FOR p IN people FILTER p.team == t._key \
             COLLECT t = p.size FILTER t == 3 RETURN t",
            1,
        ),
        (
            "FOR t IN teams FILTER t.n < 3 FOR p IN people FILTER p.team == t._key \
             COLLECT p = { team: 1 }, t = p.size FILTER p.team == t RETURN t",
            1,
        ),
        (
            "FOR t IN teams FOR v, e IN 1..1 OUTBOUND t._id links \
             COLLECT e = { confidence: t.n } FILTER e.confidence >= 0.5 RETURN e",
            39,
        ),
    ] {
        assert_eq!(same_rows(&backend, query).await, rows, "{query}");
    }
}

#[tokio::test]
async fn explain_shows_only_the_conditions_on_the_rows() {
    let backend = seeded().await;
    let report = run(
        &backend,
        "EXPLAIN FOR d IN people FILTER d.team == \"t01\" COLLECT d = d.n, k = 1 \
         FILTER d.size == 5 LET m = k FILTER d == 1 SORT m LIMIT 3 RETURN d.lang",
    )
    .await;
    let pushdown = &report[0]["sources"][0]["pushdown"];
    assert_eq!(pushdown["predicates"], json!([".team == \"t01\""]));
    assert_eq!(pushdown["projection"], json!(["n", "team"]));
    assert_eq!(pushdown["all_filters_pushed"], json!(true));
    assert_eq!(pushdown["fetch_limit"], Value::Null);
    assert_eq!(
        report[0]["pipeline"],
        json!([
            "FOR d",
            "FILTER",
            "COLLECT (2 keys)",
            "FILTER",
            "LET m",
            "FILTER",
            "SORT (1 keys)",
            "LIMIT 3",
            "RETURN"
        ])
    );
    for (query, key) in [
        (
            "FOR v, e IN 1..1 OUTBOUND \"teams/t01\" links COLLECT e = { confidence: 1 } \
             FILTER e.confidence >= 0.5 RETURN e",
            "min_confidence_pushdown",
        ),
        (
            "FOR h IN VECTOR_SEARCH(people, @v) COLLECT h = { _score: 1 } \
             FILTER h._score >= 0.5 LIMIT 3 RETURN h",
            "threshold_pushdown",
        ),
        (
            "FOR h IN TEXT_SEARCH(people, \"x\", [\"team\"]) COLLECT k = h.team \
             FILTER k == 1 LIMIT 3 RETURN k",
            "limit_pushdown",
        ),
    ] {
        let binds = HashMap::from([("v".to_string(), json!([1.0]))]);
        let binds = if query.contains("@v") {
            binds
        } else {
            HashMap::new()
        };
        let report = backend
            .query(&format!("EXPLAIN {query}"), binds)
            .await
            .unwrap();
        let source = report[0]["sources"][0].as_object().unwrap();
        assert_eq!(source.get(key), Some(&Value::Null), "{query}");
    }
}

#[tokio::test]
async fn what_a_subquery_after_a_collect_reads_is_complete() {
    let backend = seeded().await;
    for (query, rows) in [
        // Joined to a key, to a count, to a value made after the COLLECT.
        (
            "FOR p IN people COLLECT t = p.team WITH COUNT INTO n \
             LET team = (FOR x IN teams FILTER x._key == t RETURN x.size) \
             FILTER team[0] == 2 RETURN [t, n, team]",
            8,
        ),
        (
            "FOR p IN people COLLECT s = p.size AGGREGATE lo = MIN(p.n) \
             LET at = (FOR x IN teams FILTER x.n == lo RETURN x._key) FILTER LENGTH(at) > 0 RETURN [s, at]",
            7,
        ),
        (
            "FOR p IN people COLLECT s = p.size LET twice = s * 2 \
             LET at = (FOR x IN teams FILTER x.n == twice RETURN x._key) FILTER at != [] RETURN [s, at]",
            7,
        ),
        // The key has the name of the row it was made of.
        (
            "FOR p IN people COLLECT p = p.size \
             LET at = (FOR x IN teams FILTER x.n == p RETURN x._key) FILTER at != [] RETURN [p, at]",
            7,
        ),
        // It has the name of a constant that ended, here or in the query around:
        // to look up `t01` alone would leave the other groups without rows.
        (
            "LET t = \"t01\" FOR p IN people COLLECT t = p.team \
             LET y = (FOR q IN people FILTER q.team == t RETURN q.n) \
             FILTER LENGTH(y) == 10 RETURN t",
            40,
        ),
        (
            "FOR t IN [\"t01\", \"t02\"] LET s = (FOR p IN people COLLECT t = p.team \
             LET y = (FOR q IN people FILTER q.team == t RETURN q.n) \
             FILTER LENGTH(y) == 10 RETURN t) FILTER LENGTH(s) == 40 RETURN s",
            2,
        ),
        // A constant list is known before the query runs, a key is not.
        (
            "FOR p IN people COLLECT s = p.size LET ks = [\"t01\", \"t02\"] \
             LET at = (FOR x IN teams FILTER x._key IN ks AND x.n == s RETURN x._key) \
             FILTER at != [] RETURN [s, at]",
            2,
        ),
        // Two levels down, and grouping there as well.
        (
            "FOR p IN people COLLECT t = p.team FILTER t < \"t05\" LET s = (FOR x IN teams \
             FILTER x._key == t COLLECT k = x._key, z = x.size FILTER z >= 0 \
             LET y = (FOR q IN people FILTER q.team == k AND q.size == z RETURN q.n) \
             RETURN [k, y]) RETURN s",
            5,
        ),
        // A traversal that starts from the group.
        (
            "FOR p IN people COLLECT t = p.team FILTER t >= \"t30\" \
             LET led = (FOR v, e IN 1..1 OUTBOUND CONCAT(\"teams/\", t) links \
             FILTER e.confidence >= 0.5 RETURN v._key) FILTER led != [] RETURN [t, led]",
            5,
        ),
    ] {
        assert_eq!(same_rows(&backend, query).await, rows, "{query}");
    }
}

#[tokio::test]
async fn documents_named_by_a_group_are_fetched() {
    let backend = seeded().await;
    for (query, rows) in [
        (
            "FOR p IN people COLLECT t = p.team FILTER DOCUMENT(CONCAT(\"teams/\", t)).size == 3 RETURN t",
            8,
        ),
        // One read leads to the next.
        (
            "FOR p IN people COLLECT t = p.team LET team = DOCUMENT(CONCAT(\"teams/\", t)) \
             LET lead = DOCUMENT(team.lead) FILTER lead.size == 6 SORT team.n RETURN lead._key",
            5,
        ),
        // Of another kind until it is there.
        (
            "FOR p IN people COLLECT t = p.team WITH COUNT INTO n \
             FILTER DOCUMENT(CONCAT(\"teams/\", t)).n + n > 45 RETURN t",
            4,
        ),
        (
            "FOR p IN people COLLECT t = p.team LET s = (FOR x IN [1] \
             COLLECT k = DOCUMENT(CONCAT(\"teams/\", t)).size FILTER k == 4 RETURN k) \
             FILTER s != [] RETURN t",
            8,
        ),
    ] {
        assert_eq!(same_rows(&backend, query).await, rows, "{query}");
    }
    // For the groups the LIMIT leaves, when only the RETURN reads it.
    let report = run(
        &backend,
        "EXPLAIN ANALYZE FOR p IN people COLLECT t = p.team WITH COUNT INTO n \
         LET team = DOCUMENT(CONCAT(\"teams/\", t)) SORT t LIMIT 3 RETURN [team.size, n]",
    )
    .await;
    assert_eq!(report[0]["stats"]["document_fetches"], json!(3));
}

/// Behind the LIMIT the groups are known when a collection is read for them.
#[tokio::test]
async fn a_subquery_only_the_return_reads_looks_up_the_groups_that_are_left() {
    let backend = seeded().await;
    let query = "FOR p IN people COLLECT s = p.size, t = p.team WITH COUNT INTO n SORT t, s LIMIT 2 \
                 RETURN { t, of: (FOR x IN people FILTER x.team == t RETURN x.n) }";
    same_rows(&backend, query).await;
    let report = run(&backend, &format!("EXPLAIN ANALYZE {query}")).await;
    let inner = &report[0]["sources"][1];
    assert_eq!(inner["var"], "x");
    assert_eq!(inner["rows"], json!(10));
    assert_eq!(inner["join_values"], json!({"team": 1}));
    assert_eq!(
        inner["lookup"],
        json!({"index": "by_team", "field": "team"})
    );
}

#[tokio::test]
async fn a_mutation_may_filter_the_groups_of_its_subquery() {
    let backend = seeded().await;
    let query = "FOR t IN (FOR p IN people FILTER p.n < 45 COLLECT k = p.team WITH COUNT INTO n \
                 FILTER n > 1 LET size = n * 100 RETURN { k, size }) \
                 UPDATE t.k WITH { size: t.size } IN teams RETURN NEW._key";
    let binds = HashMap::new();
    let mode = QueryMode::ReadWrite;
    let budget = ExecutionBudget::default();
    let updated =
        parse_and_execute_backend_with_options(query, &backend, &binds, mode, budget).await;
    assert_eq!(updated.unwrap().len(), 5);
    let refused = "FOR t IN (FOR p IN people COLLECT k = p.team FILTER DOCUMENT(k) != null RETURN k) \
                   REMOVE t IN teams";
    let refused = parse_and_execute_backend_with_options(refused, &backend, &binds, mode, budget)
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("DOCUMENT() is not supported"),
        "{refused}"
    );
}

async fn within(backend: &NativeBackend, query: &str, max: u64) -> Result<usize, ExecutionError> {
    let budget = ExecutionBudget {
        max_memory_bytes: Some(max),
        ..ExecutionBudget::unlimited()
    };
    let mode = QueryMode::ReadOnly;
    parse_and_execute_backend_with_options(query, backend, &HashMap::new(), mode, budget)
        .await
        .map(|rows| rows.len())
}

/// The smallest budget, to 256 bytes, under which `query` passes.
async fn needed(backend: &NativeBackend, query: &str) -> u64 {
    let (mut refused, mut accepted) = (0u64, 1u64 << 28);
    within(backend, query, accepted).await.unwrap();
    while accepted - refused > 256 {
        let middle = refused + (accepted - refused) / 2;
        if within(backend, query, middle).await.is_ok() {
            accepted = middle;
        } else {
            refused = middle;
        }
    }
    accepted
}

/// Each different value is counted while the groups are made. What
/// `COUNT_DISTINCT` kept is given back after that, what `UNIQUE` returns is
/// not.
#[tokio::test]
async fn the_different_values_of_a_group_are_counted_against_the_memory_budget() {
    let backend = NativeBackend::new();
    let kind = CollectionType::Document;
    backend.ensure_collection("c", kind).await.unwrap();
    let docs = (0..200)
        .map(|i| {
            json!({"_key": format!("k{i:03}"), "same": "x".repeat(1_000),
                   "own": format!("{i:03}{}", "x".repeat(997))})
        })
        .collect();
    backend.bulk_insert("c", docs).unwrap();
    // Read by every query, so that only the aggregate differs.
    let read = "FOR d IN c FILTER d.same != d.own COLLECT AGGREGATE";
    let base = needed(
        &backend,
        &format!("{read} n = COUNT([d.same, d.own]) RETURN n"),
    )
    .await;
    let held = 200 * 1_000;
    for (aggregate, at_least, below) in [
        ("COUNT_DISTINCT(d.own)", held, held + held / 4),
        ("COUNT_DISTINCT(d.same)", 0, 5_000),
        ("UNIQUE(d.own)", 2 * held, 2 * held + held / 2),
        ("UNIQUE(d.same)", 0, 5_000),
    ] {
        let query = format!("{read} n = {aggregate} RETURN 1");
        let more = needed(&backend, &query).await.saturating_sub(base);
        assert!(
            (at_least..below).contains(&more),
            "{aggregate}: {more} bytes, expected {at_least}..{below}"
        );
    }
    // What is built of the groups fits where the values were.
    let head = format!("{read} n = COUNT_DISTINCT(d.own), x = MAX(d.own)");
    let eighty = vec!["1"; 80].join(", ");
    let built = format!("{head} LET pad = (FOR i IN [{eighty}] RETURN x) RETURN LENGTH(pad)");
    let (peak, after) = (
        needed(&backend, &format!("{head} RETURN 1")).await,
        needed(&backend, &built).await,
    );
    assert!(after <= peak + 2_000, "{after} {peak}");
}
