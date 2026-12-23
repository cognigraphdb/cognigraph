//! A traversal past a limit names what its caller can still change, and
//! nothing that would not help.

use cognigraph_core::{TraversalOpts, traversal_budget_exceeded, traversal_bytes_exceeded};
use serde_json::{Value, json};

fn opts(given: Value) -> TraversalOpts {
    let mut opts = json!({"edge_collection": "links", "max_depth": 1});
    let given = given.as_object().unwrap().clone();
    opts.as_object_mut().unwrap().extend(given);
    serde_json::from_value(opts).unwrap()
}

const EACH_VERTEX_ONCE: &str =
    r#"return each vertex once, in CGQL with `OPTIONS { uniqueVertices: "global" }`"#;

#[test]
fn the_advice_follows_the_options() {
    for (given, advice) in [
        (
            json!({}),
            format!("set a minimum confidence or {EACH_VERTEX_ONCE}"),
        ),
        (
            json!({"max_depth": 2, "direction": "any", "min_confidence": 0.5}),
            format!(
                "lower the depth, follow one direction, raise the minimum confidence or {EACH_VERTEX_ONCE}"
            ),
        ),
        (
            json!({"max_depth": 2, "direction": "inbound", "unique_vertices": "global"}),
            "lower the depth or set a minimum confidence".to_string(),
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
