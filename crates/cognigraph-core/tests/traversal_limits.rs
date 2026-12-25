//! A traversal past a limit names what its caller can still change, and
//! nothing that would not help.

use cognigraph_core::{
    Direction, EdgeSource, TraversalOpts, check_edge_sources, traversal_budget_exceeded,
    traversal_bytes_exceeded,
};
use serde_json::{Value, json};

fn opts(given: Value) -> TraversalOpts {
    let mut opts = json!({"edges": [{"collection": "links"}], "max_depth": 1});
    let given = given.as_object().unwrap().clone();
    opts.as_object_mut().unwrap().extend(given);
    serde_json::from_value(opts).unwrap()
}

const EACH_VERTEX_ONCE: &str = r#"return each vertex once, with `unique_vertices` set to "global" or in CGQL with `OPTIONS { uniqueVertices: "global" }`"#;

#[test]
fn the_advice_follows_the_options() {
    for (given, advice) in [
        (
            json!({}),
            format!("set a minimum confidence or {EACH_VERTEX_ONCE}"),
        ),
        (
            json!({"max_depth": 2, "min_confidence": 0.5,
                "edges": [{"collection": "links", "direction": "any"}]}),
            format!(
                "lower the depth, follow one direction, raise the minimum confidence or {EACH_VERTEX_ONCE}"
            ),
        ),
        (
            json!({"max_depth": 2, "unique_vertices": "global",
                "edges": [{"collection": "links", "direction": "inbound"}]}),
            "lower the depth or set a minimum confidence".to_string(),
        ),
        (
            json!({"unique_vertices": "global",
                "edges": [{"collection": "links"}, {"collection": "parts", "direction": "any"}]}),
            "follow fewer edge collections, follow one direction or set a minimum confidence"
                .to_string(),
        ),
        (
            json!({"unique_vertices": "global", "min_confidence": 0}),
            "raise the minimum confidence".to_string(),
        ),
    ] {
        let opts = opts(given);
        assert_eq!(
            traversal_budget_exceeded("v/a", &opts).to_string(),
            format!(
                "Validation error: traversal from `v/a` expands more than 10000 paths; {advice}"
            )
        );
        assert_eq!(
            traversal_bytes_exceeded("v/a", &opts).to_string(),
            format!(
                "Validation error: traversal from `v/a` returns more than 64 MiB of documents along its paths; {advice}"
            )
        );
    }
}

#[test]
fn a_traversal_lists_every_edge_collection_once() {
    let check = |names: &[&str]| {
        // A direction of its own does not make it another collection.
        let directions = [Direction::Outbound, Direction::Inbound, Direction::Any];
        let edges = names.iter().zip(directions.into_iter().cycle());
        let edges: Vec<_> = edges
            .map(|(name, direction)| EdgeSource::new(*name, direction))
            .collect();
        check_edge_sources(&edges).map_err(|error| error.to_string())
    };
    assert_eq!(check(&["links"]), Ok(()));
    assert_eq!(check(&["links", "parts", "Links"]), Ok(()));
    assert_eq!(
        check(&[]).unwrap_err(),
        "Validation error: a traversal needs an edge collection"
    );
    for twice in [&["links", "links"][..], &["parts", "links", "x", "links"]] {
        assert_eq!(
            check(twice).unwrap_err(),
            "Validation error: edge collection `links` is listed more than once in a traversal",
            "{twice:?}"
        );
    }
}
