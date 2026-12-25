use serde_json::{Value, json};

use super::*;
use Direction::{Any, Inbound, Outbound};

fn named(one: Option<&str>, several: Option<Value>, direction: Direction) -> Result<Value, String> {
    let several = match several.map(serde_json::from_value::<Vec<NamedEdges>>) {
        Some(Err(error)) => return Err(error.to_string()),
        Some(Ok(several)) => Some(several),
        None => None,
    };
    named_edge_sources(one.map(Into::into), several, direction)
        .map(|edges| serde_json::to_value(edges).unwrap())
        .map_err(|error| error.to_string())
}

#[test]
fn a_caller_names_one_collection_or_several_or_none() {
    let source = |collection: &str, direction: Direction| json!({ "collection": collection, "direction": direction });
    for (one, several, direction, expected) in [
        (
            None,
            None,
            Outbound,
            vec![source("document_relations", Outbound)],
        ),
        (
            None,
            None,
            Inbound,
            vec![source("document_relations", Inbound)],
        ),
        (Some("knows"), None, Any, vec![source("knows", Any)]),
        (
            None,
            Some(json!(["b", { "edge_collection": "a", "direction": "inbound" }])),
            Outbound,
            vec![source("b", Outbound), source("a", Inbound)],
        ),
        // The common direction is for those without one of their own.
        (
            None,
            Some(json!([
                { "edge_collection": "a" },
                { "edge_collection": "b", "direction": null },
                { "edge_collection": "c", "direction": "outbound" }
            ])),
            Any,
            vec![source("a", Any), source("b", Any), source("c", Outbound)],
        ),
    ] {
        assert_eq!(named(one, several, direction).unwrap(), json!(expected));
    }
}

#[test]
fn what_a_traversal_cannot_follow_is_refused() {
    for (one, several, expected) in [
        (Some("a"), json!(["b"]), "cannot both be given"),
        (Some("a"), json!([]), "cannot both be given"),
        (None, json!([]), "a traversal needs an edge collection"),
        (
            None,
            json!(["a", "b", "a"]),
            "edge collection `a` is listed more than once",
        ),
        // Once in each direction is `any`.
        (
            None,
            json!([
                { "edge_collection": "a", "direction": "inbound" },
                { "edge_collection": "a", "direction": "outbound" }
            ]),
            "edge collection `a` is listed more than once",
        ),
        (None, json!([5]), "expected the name of an edge collection"),
        (
            None,
            json!([null]),
            "expected the name of an edge collection",
        ),
        (
            None,
            json!([{ "direction": "any" }]),
            "expected the name of an edge collection",
        ),
        (
            None,
            json!([{ "edge_collection": "a", "depth": 1 }]),
            "expected the name of an edge collection",
        ),
        (
            None,
            json!([{ "edge_collection": "a", "direction": "up" }]),
            "expected the name of an edge collection",
        ),
    ] {
        let refused = named(one, Some(several.clone()), Outbound).unwrap_err();
        assert!(refused.contains(expected), "{several}: {refused}");
    }
}
