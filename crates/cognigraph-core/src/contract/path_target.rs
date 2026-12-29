//! A traversal with a target, on a graph whose shortest and best paths differ.

use serde_json::{Value, json};

use crate::{CogniGraphError, CollectionType, GraphBackend, TraversalOpts};

/// With a target a traversal returns the best paths to it or nothing: those
/// with the fewest edges, or those with the best scores. They are chosen
/// among the paths within the depths whose edges all pass `min_confidence`.
pub async fn traversal_target_contract(backend: &dyn GraphBackend, prefix: &str) {
    let docs = format!("{prefix}_target_docs");
    let [links, cites] = ["links", "cites"].map(|name| format!("{prefix}_target_{name}"));
    for (name, kind) in [
        (&docs, CollectionType::Document),
        (&links, CollectionType::Edge),
        (&cites, CollectionType::Edge),
    ] {
        backend.drop_collection(name).await.ok();
        backend.ensure_collection(name, kind).await.unwrap();
    }
    for key in [
        "s", "m", "t", "w", "p", "q", "r", "z", "f", "g", "h", "i", "alone",
    ] {
        let vertex = json!({"_key": key});
        backend.create_document(&docs, vertex).await.unwrap();
    }
    // `t` is one weak edge or two strong ones away, by the better of two
    // edges from `m`. There is a way back, and an edge from `m` to itself.
    for (collection, key, from, to, confidence) in [
        (&links, "1", "s", "t", json!(0.1)),
        (&links, "2", "s", "m", json!(0.9)),
        (&links, "3", "m", "t", json!(0.5)),
        (&links, "4", "m", "t", json!(0.9)),
        (&links, "5", "t", "s", Value::Null),
        (&links, "6", "m", "m", json!(1)),
        // `r` is one weak edge or two strong ones from `p`, and `z` is behind it.
        (&links, "7", "p", "q", json!(1)),
        (&links, "8", "p", "r", json!(0.1)),
        (&links, "90", "q", "r", json!(1)),
        (&links, "91", "r", "z", json!(1)),
        // From `f` to `i` the score is the same over two edges and over three,
        // but not to the last digit when it is multiplied up step by step.
        (&links, "92", "f", "g", json!(0.64)),
        (&links, "93", "g", "i", json!(0.512)),
        (&links, "94", "g", "h", json!(0.8)),
        (&links, "95", "h", "i", json!(0.8)),
        (&cites, "1", "w", "t", json!(1)),
        (&cites, "2", "s", "t", json!(0.1)),
    ] {
        let edge = json!({"_key": key, "_from": format!("{docs}/{from}"),
            "_to": format!("{docs}/{to}"), "confidence": confidence, "in": collection});
        backend.create_edge(collection, edge).await.unwrap();
    }

    let opts = |edges: &[(&str, &str)], to: &str, prefer: &str, more: Value| -> TraversalOpts {
        let edges = edges.iter().map(|(collection, direction)| {
            let collection = format!("{prefix}_target_{collection}");
            json!({"collection": collection, "direction": direction})
        });
        let mut opts = json!({"max_depth": 100, "edges": edges.collect::<Vec<_>>(),
            "target": {"vertex": format!("{docs}/{to}"), "prefer": prefer}});
        let more = more.as_object().unwrap().clone();
        opts.as_object_mut().unwrap().extend(more);
        serde_json::from_value(opts).unwrap()
    };
    const OUT: &[(&str, &str)] = &[("links", "outbound")];
    const IN: &[(&str, &str)] = &[("links", "inbound")];
    const ANY: &[(&str, &str)] = &[("links", "any")];
    const BOTH: &[(&str, &str)] = &[("links", "outbound"), ("cites", "inbound")];
    const LINKS_FIRST: &[(&str, &str)] = &[("links", "outbound"), ("cites", "outbound")];
    const CITES_FIRST: &[(&str, &str)] = &[("cites", "outbound"), ("links", "outbound")];
    // Each path as its edges, `l` and `c` for the collection they are in, and
    // its score. `None` when there is no path.
    for (edges, from, to, prefer, more, expected) in [
        (OUT, "s", "t", "steps", json!({}), Some(("l1", 0.08))),
        (OUT, "s", "t", "score", json!({}), Some(("l2 l4", 0.5184))),
        (
            OUT,
            "s",
            "t",
            "steps",
            json!({"min_confidence": 0.5}),
            Some(("l2 l4", 0.5184)),
        ),
        (
            OUT,
            "s",
            "t",
            "score",
            json!({"min_confidence": 0.5}),
            Some(("l2 l4", 0.5184)),
        ),
        (
            OUT,
            "s",
            "t",
            "score",
            json!({"min_confidence": 0.95}),
            None,
        ),
        (
            OUT,
            "s",
            "t",
            "score",
            json!({"max_depth": 1}),
            Some(("l1", 0.08)),
        ),
        // The better way to `r` is too long to go on from there.
        (
            OUT,
            "p",
            "z",
            "score",
            json!({"max_depth": 2}),
            Some(("l8 l91", 0.064)),
        ),
        (
            OUT,
            "p",
            "z",
            "score",
            json!({}),
            Some(("l7 l90 l91", 0.512)),
        ),
        (
            OUT,
            "f",
            "i",
            "score",
            json!({}),
            Some(("l92 l93", 0.2097152)),
        ),
        // Without a price for each step only confidence counts, and with
        // nothing left after a step only the number of steps.
        (
            OUT,
            "s",
            "t",
            "score",
            json!({"path_decay": 1.0}),
            Some(("l2 l4", 0.81)),
        ),
        (
            OUT,
            "s",
            "t",
            "score",
            json!({"path_decay": 0.0}),
            Some(("l1", 0.0)),
        ),
        (OUT, "m", "s", "steps", json!({}), Some(("l4 l5", 0.576))),
        (OUT, "m", "s", "steps", json!({"max_depth": 1}), None),
        (IN, "s", "t", "steps", json!({}), Some(("l5", 0.8))),
        (IN, "t", "s", "score", json!({}), Some(("l4 l2", 0.5184))),
        (ANY, "s", "t", "steps", json!({}), Some(("l5", 0.8))),
        (BOTH, "s", "w", "steps", json!({}), Some(("l1 c1", 0.064))),
        (
            BOTH,
            "s",
            "w",
            "score",
            json!({}),
            Some(("l2 l4 c1", 0.41472)),
        ),
        // Equal edges of two collections: the one listed first.
        (
            LINKS_FIRST,
            "s",
            "t",
            "steps",
            json!({}),
            Some(("l1", 0.08)),
        ),
        (
            CITES_FIRST,
            "s",
            "t",
            "steps",
            json!({}),
            Some(("c2", 0.08)),
        ),
        (OUT, "s", "alone", "steps", json!({}), None),
        (OUT, "s", "alone", "score", json!({}), None),
        (OUT, "s", "unknown", "steps", json!({}), None),
        (OUT, "unknown", "s", "score", json!({}), None),
        // From a vertex to itself there is only the path without an edge.
        (
            OUT,
            "s",
            "s",
            "steps",
            json!({"min_depth": 0}),
            Some(("", 1.0)),
        ),
        (
            OUT,
            "s",
            "s",
            "score",
            json!({"min_depth": 0, "max_depth": 0}),
            Some(("", 1.0)),
        ),
        (OUT, "s", "s", "steps", json!({}), None),
        (OUT, "m", "m", "score", json!({}), None),
        (
            OUT,
            "s",
            "t",
            "steps",
            json!({"min_depth": 0, "max_depth": 0}),
            None,
        ),
    ] {
        let label = format!("{edges:?} from {from} to {to} by {prefer}, {more}");
        let start = format!("{docs}/{from}");
        let paths = backend
            .traverse(&start, &opts(edges, to, prefer, more))
            .await
            .unwrap();
        assert!(paths.len() <= 1, "{label}");
        let found = paths.first().map(|path| {
            assert_eq!(path.depth, path.edges.len(), "{label}");
            assert_eq!(path.vertices.len(), path.depth + 1, "{label}");
            assert_eq!(path.vertices[0]["_key"], from, "{label}");
            assert_eq!(path.vertices[path.depth]["_key"], to, "{label}");
            let edges = path.edges.iter().map(|edge| {
                let links = edge["in"] == json!(links);
                let key = edge["_key"].as_str().unwrap();
                format!("{}{key}", if links { "l" } else { "c" })
            });
            (edges.collect::<Vec<_>>().join(" "), path.score)
        });
        match (&found, expected) {
            (Some((edges, score)), Some((expected, expected_score))) => {
                assert_eq!(edges, expected, "{label}");
                assert!((score - expected_score).abs() < 1e-12, "{label}: {score}");
            }
            (found, expected) => assert_eq!(found.is_some(), expected.is_some(), "{label}"),
        }
    }

    // Several, best first. Each differs from the others by an edge, none visits
    // a vertex twice, and there may be fewer than asked for.
    for (edges, from, to, prefer, k, more, expected) in [
        (OUT, "s", "t", "steps", 3, json!({}), "l1, l2 l4, l2 l3"),
        (OUT, "s", "t", "score", 3, json!({}), "l2 l4, l2 l3, l1"),
        (OUT, "s", "t", "score", 2, json!({}), "l2 l4, l2 l3"),
        (OUT, "s", "t", "steps", 100, json!({}), "l1, l2 l4, l2 l3"),
        (OUT, "s", "t", "steps", 3, json!({"max_depth": 1}), "l1"),
        (
            OUT,
            "s",
            "t",
            "score",
            3,
            json!({"min_confidence": 0.5}),
            "l2 l4, l2 l3",
        ),
        // Edges of two collections, both ways.
        (ANY, "s", "t", "steps", 9, json!({}), "l5, l1, l2 l4, l2 l3"),
        (LINKS_FIRST, "s", "t", "steps", 2, json!({}), "l1, c2"),
        (CITES_FIRST, "s", "t", "steps", 2, json!({}), "c2, l1"),
        // The same score over two edges and over three.
        (OUT, "f", "i", "score", 9, json!({}), "l92 l93, l92 l94 l95"),
        // Nothing left of a score after a step: fewer edges first.
        (
            OUT,
            "s",
            "t",
            "score",
            9,
            json!({"path_decay": 0.0}),
            "l1, l2 l3, l2 l4",
        ),
        (
            OUT,
            "s",
            "t",
            "score",
            9,
            json!({"path_decay": 1.0}),
            "l2 l4, l2 l3, l1",
        ),
        (OUT, "s", "alone", "score", 9, json!({}), ""),
        // To itself there is one path, the one without an edge.
        (OUT, "s", "s", "steps", 9, json!({"min_depth": 0}), "."),
        (OUT, "s", "s", "score", 9, json!({}), ""),
    ] {
        let label = format!("{k} paths, {edges:?} from {from} to {to} by {prefer}, {more}");
        let mut opts = opts(edges, to, prefer, more);
        opts.target.as_mut().unwrap().k = k;
        let start = format!("{docs}/{from}");
        let paths = backend.traverse(&start, &opts).await.unwrap();
        let found = paths.iter().map(|path| {
            assert_eq!(path.depth, path.edges.len(), "{label}");
            assert_eq!(path.vertices[0]["_key"], from, "{label}");
            assert_eq!(path.vertices[path.depth]["_key"], to, "{label}");
            let edges = path.edges.iter().map(|edge| {
                let links = edge["in"] == json!(links);
                let key = edge["_key"].as_str().unwrap();
                format!("{}{key}", if links { "l" } else { "c" })
            });
            let edges = edges.collect::<Vec<_>>().join(" ");
            if edges.is_empty() { ".".into() } else { edges }
        });
        let found: Vec<String> = found.collect();
        assert_eq!(found.join(", "), expected, "{label}");
    }

    let start = format!("{docs}/s");
    for refused in [
        json!({"max_depth": 101}),
        json!({"min_depth": 2}),
        json!({"path_decay": 1.5}),
        json!({"target": {"vertex": format!("{docs}/t"), "k": 0}}),
        json!({"target": {"vertex": format!("{docs}/t"), "k": 101}}),
    ] {
        let label = refused.to_string();
        let refused = opts(OUT, "t", "score", refused);
        let error = backend.traverse(&start, &refused).await;
        assert!(
            matches!(error, Err(CogniGraphError::ValidationError(_))),
            "{label}"
        );
    }
    let gone = opts(&[("gone", "outbound")], "t", "steps", json!({}));
    assert!(matches!(
        backend.traverse(&start, &gone).await,
        Err(CogniGraphError::CollectionNotFound(_))
    ));

    for name in [&links, &cites, &docs] {
        backend.drop_collection(name).await.unwrap();
    }
}
