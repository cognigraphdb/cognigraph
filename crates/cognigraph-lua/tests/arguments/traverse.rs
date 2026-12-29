//! `graph.traverse` with every option, against the same traversal in CGQL and
//! in every storage mode.

use serde_json::{Value, json};

use super::support::Host;
use super::support::stores::{Folder, stores};
use cognigraph_core::CollectionType;

/// a -knows-> b -knows-> d, a -knows-> c -knows-> d (weak), and
/// b -works_at-> x, c -works_at-> x.
async fn seed(host: &Host) {
    for (name, kind) in [
        ("people", CollectionType::Document),
        ("firms", CollectionType::Document),
        ("knows", CollectionType::Edge),
        ("works_at", CollectionType::Edge),
        ("document_relations", CollectionType::Edge),
    ] {
        host.store.ensure_collection(name, kind).await.unwrap();
    }
    for key in ["a", "b", "c", "d"] {
        host.store
            .create_document("people", json!({"_key": key}))
            .await
            .unwrap();
    }
    host.store
        .create_document("firms", json!({"_key": "x"}))
        .await
        .unwrap();
    for (collection, key, from, to, confidence) in [
        ("knows", "1", "people/a", "people/b", 0.9),
        ("knows", "2", "people/a", "people/c", 0.8),
        ("knows", "3", "people/b", "people/d", 0.9),
        ("knows", "4", "people/c", "people/d", 0.2),
        ("works_at", "1", "people/b", "firms/x", 1.0),
        ("works_at", "2", "people/c", "firms/x", 1.0),
        ("document_relations", "1", "people/d", "people/a", 1.0),
    ] {
        host.store
            .create_edge(
                collection,
                json!({"_key": key, "_from": from, "_to": to, "confidence": confidence}),
            )
            .await
            .unwrap();
    }
}

/// The edges and the end of each path, which say which path it is.
fn paths(of: &Value) -> Vec<String> {
    let rows = of.as_array().unwrap();
    rows.iter().map(|row| row.to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_traversal_gives_the_rows_of_the_same_query() {
    let folder = Folder::new();
    for (mode, store) in stores(&folder) {
        let host = Host::on(store);
        seed(&host).await;
        for (options, query) in [
            (
                "{ edge_collection = 'knows' }",
                "1..3 OUTBOUND 'people/a' knows",
            ),
            (
                "{ edge_collection = 'knows', direction = 'any', max_depth = 2 }",
                "1..2 ANY 'people/a' knows",
            ),
            (
                "{ edge_collections = { 'knows', 'works_at' }, min_depth = 2, max_depth = 2 }",
                "2..2 OUTBOUND 'people/a' knows, works_at",
            ),
            (
                "{ edge_collections = { 'knows', { edge_collection = 'works_at', direction = 'inbound' } }, max_depth = 4 }",
                "1..4 OUTBOUND 'people/a' knows, INBOUND works_at",
            ),
            (
                "{ edge_collections = { { edge_collection = 'works_at', direction = 'outbound' }, { edge_collection = 'knows' } }, direction = 'any', max_depth = 2 }",
                "1..2 ANY 'people/a' OUTBOUND works_at, knows",
            ),
            (
                "{ edge_collections = { 'knows', 'works_at' }, unique_vertices = 'global' }",
                "1..3 OUTBOUND 'people/a' knows, works_at OPTIONS { uniqueVertices: \"global\" }",
            ),
            (
                "{ edge_collection = 'knows', unique_vertices = 'path', min_confidence = 0.5 }",
                "1..3 OUTBOUND 'people/a' knows OPTIONS { minConfidence: 0.5, uniqueVertices: \"path\" }",
            ),
            (
                "{ edge_collection = 'knows', min_depth = 0, max_depth = 0 }",
                "0..0 OUTBOUND 'people/a' knows",
            ),
            (
                "{ edge_collections = { 'knows', { edge_collection = 'works_at', direction = 'any' } }, target_vertex = 'people/d' }",
                "1..100 OUTBOUND 'people/a' TO 'people/d' knows, ANY works_at",
            ),
            (
                "{ edge_collection = 'knows', target_vertex = 'people/d', prefer = 'score', max_depth = 5, path_decay = 0.8 }",
                "1..5 OUTBOUND 'people/a' TO 'people/d' knows OPTIONS { prefer: \"score\" }",
            ),
            (
                "{ edge_collection = 'knows', target_vertex = 'people/a', prefer = 'steps', min_depth = 0 }",
                "0..100 OUTBOUND 'people/a' TO 'people/a' knows OPTIONS { prefer: \"steps\" }",
            ),
            (
                "{ edge_collections = { 'knows', 'works_at' }, direction = 'any', target_vertex = 'people/d', k = 5 }",
                "1..100 ANY 'people/a' TO 'people/d' knows, works_at OPTIONS { k: 5 }",
            ),
        ] {
            let query = query.replace('\'', "\"");
            let script = format!(
                r#"
                local shown = {{}}
                for i, path in ipairs(graph.traverse("people/a", {options})) do
                    local edges, last = {{}}, path.vertices[#path.vertices]
                    for n, edge in ipairs(path.edges) do edges[n] = edge._id end
                    shown[i] = {{ last = last._id, edges = edges, depth = path.depth, score = path.score }}
                end
                local rows = graph.query([==[
                    FOR v, e, p IN {query}
                    RETURN {{ last: v._id, edges: (FOR step IN p.edges RETURN step._id), depth: p.depth, score: p.score }}
                ]==])
                -- Copied like the paths: a copy of 1.0 is written as 1.
                for i, row in ipairs(rows) do
                    rows[i] = {{ last = row.last, edges = row.edges, depth = row.depth, score = row.score }}
                end
                return {{ shown, rows }}"#
            );
            let both = host.answer(&script).await;
            let (mut lua, mut cgql) = (paths(&both[0]), paths(&both[1]));
            assert!(!lua.is_empty(), "{mode} {options}");
            // Both follow the collections in the order listed.
            assert_eq!(lua, cgql, "{mode} {options}");
            lua.sort();
            cgql.sort();
            lua.dedup();
            assert_eq!(lua.len(), cgql.len(), "{mode} {options}: a path twice");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_defaults_are_the_ones_documented() {
    let host = Host::empty();
    seed(&host).await;
    let script = r#"
        local function ids(paths)
            local seen = {}
            for i, path in ipairs(paths) do seen[i] = path.vertices[#path.vertices]._id .. " " .. path.score end
            return seen
        end
        local named = { edge_collection = "document_relations", direction = "outbound", max_depth = 3,
                        min_depth = 1, path_decay = 0.8, unique_vertices = "path" }
        return { ids(graph.traverse("people/d")), ids(graph.traverse("people/d", {})), ids(graph.traverse("people/d", named)) }"#;
    let seen = host.answer(script).await;
    assert_eq!(seen[0], json!(["people/a 0.8"]));
    assert_eq!(seen[0], seen[1]);
    assert_eq!(seen[0], seen[2]);
}

/// `after_key` continues where a page ended, so a vertex with any number of
/// edges can be read.
#[tokio::test(flavor = "multi_thread")]
async fn neighbors_are_read_page_by_page() {
    let folder = Folder::new();
    for (mode, store) in stores(&folder) {
        let host = Host::on(store);
        seed(&host).await;
        for n in 0..23 {
            let edge = json!({"_key": format!("p{n:03}"), "_from": "people/a", "_to": format!("people/n{n}")});
            host.store.create_edge("knows", edge).await.unwrap();
        }
        let script = r#"
            local keys, last = {}, nil
            repeat
                local page = graph.neighbors("people/a", { edge_collection = "knows", limit = 7, after_key = last })
                for _, edge in ipairs(page) do keys[#keys + 1] = edge._key end
                last = #page > 0 and page[#page]._key or nil
            until #page < 7
            local all = {}
            for i, edge in ipairs(graph.neighbors("people/a", { edge_collection = "knows" })) do all[i] = edge._key end
            return { keys, all }"#;
        let seen = host.answer(script).await;
        assert_eq!(seen[0].as_array().unwrap().len(), 25, "{mode}");
        assert_eq!(seen[0], seen[1], "{mode}");
    }
}

/// A line of twelve steps from `people/a`, and a shorter way to its third
/// vertex that is worth less.
#[tokio::test(flavor = "multi_thread")]
async fn a_target_gives_the_best_paths_to_it() {
    let folder = Folder::new();
    for (mode, store) in stores(&folder) {
        let host = Host::on(store);
        seed(&host).await;
        let steps = (0..12).map(|n| (n, n + 1, 1.0)).chain([(0, 3, 0.3)]);
        for (from, to, confidence) in steps {
            let edge = json!({"_from": format!("line/{from}"), "_to": format!("line/{to}"), "confidence": confidence});
            host.store.create_edge("steps", edge).await.unwrap();
        }
        let script = r#"
            local function depths(target, options)
                options.target_vertex, options.edge_collection = target, "steps"
                local found = {}
                for i, path in ipairs(graph.traverse("line/0", options)) do found[i] = path.depth end
                return found
            end
            return {
                far = depths("line/12", {}),
                near = depths("line/3", {}),
                best = depths("line/3", { prefer = "score" }),
                both = depths("line/3", { k = 5 }),
                better = depths("line/3", { k = 2, prefer = "score" }),
                short = depths("line/12", { max_depth = 9 }),
                gone = depths("line/x", {}),
                back = depths("line/12", { direction = "inbound" }),
                start = depths("line/0", { min_depth = 0, max_depth = 0 }),
            }"#;
        let seen = host.answer(script).await;
        for (name, wanted) in [
            ("far", json!([10])),
            ("near", json!([1])),
            ("best", json!([3])),
            ("both", json!([1, 3])),
            ("better", json!([3, 1])),
            ("short", json!([])),
            ("gone", json!([])),
            ("back", json!([])),
            ("start", json!([0])),
        ] {
            // An empty table is written as an object.
            let found = &seen[name];
            let empty = found.as_object().is_some_and(|table| table.is_empty());
            let found = if empty { &json!([]) } else { found };
            assert_eq!(*found, wanted, "{mode} {name}");
        }
    }
}
