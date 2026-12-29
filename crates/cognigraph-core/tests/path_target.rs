//! A traversal with a target gives the best paths to it: which options go with
//! it, how far it may look, and what a search that gives up says.

use cognigraph_core::{
    MAX_SHORTEST_PATH_DEPTH, MAX_SHORTEST_PATHS, PathTarget, PreferredPath, TraversalOpts,
    UniqueVertices, check_traversal_opts, default_traversal_depth, is_better_score, path_target,
    shortest_path_budget_exceeded, traversal_bytes_exceeded,
};
use serde_json::{Value, json};

fn opts(given: Value) -> TraversalOpts {
    let mut opts = json!({"edges": [{"collection": "links"}]});
    let given = given.as_object().unwrap().clone();
    opts.as_object_mut().unwrap().extend(given);
    serde_json::from_value(opts).unwrap()
}

/// The refusal of `given`, without the words every one of them starts with.
fn refusal(given: Value) -> Option<String> {
    let refused = check_traversal_opts(&opts(given)).err()?.to_string();
    Some(refused.strip_prefix("Validation error: ").unwrap().into())
}

fn target() -> PathTarget {
    PathTarget {
        vertex: "v/b".into(),
        prefer: PreferredPath::Steps,
        k: 1,
    }
}

#[test]
fn a_target_changes_the_default_and_the_greatest_depth() {
    assert_eq!(default_traversal_depth(None), 3);
    assert_eq!(default_traversal_depth(Some(&target())), 100);
    assert_eq!(MAX_SHORTEST_PATH_DEPTH, 100);

    let to = json!({"vertex": "v/b"});
    assert_eq!(refusal(json!({"max_depth": 100, "target": to})), None);
    assert_eq!(
        refusal(json!({"max_depth": 101, "target": to})).unwrap(),
        "`max_depth` is 101; the maximum with a target is 100"
    );
    assert_eq!(refusal(json!({"max_depth": 10})), None);
    assert_eq!(
        refusal(json!({"max_depth": 11})).unwrap(),
        "`max_depth` is 11; the maximum is 10"
    );
}

#[test]
fn the_range_with_a_target_starts_at_zero_or_one() {
    let to = json!({"vertex": "v/b"});
    for (min, max) in [(0, 0), (0, 5), (1, 1), (1, 100)] {
        let given = json!({"min_depth": min, "max_depth": max, "target": to});
        assert_eq!(refusal(given), None, "{min}..{max}");
    }
    assert_eq!(
        refusal(json!({"min_depth": 2, "max_depth": 5, "target": to})).unwrap(),
        "`min_depth` is 2; with a target it is 0 or 1, because the shortest path has no least length"
    );
    assert_eq!(
        refusal(json!({"min_depth": 1, "max_depth": 0, "target": to})).unwrap(),
        "`min_depth` is 1 and `max_depth` is 0, so there is no path"
    );
    assert_eq!(refusal(json!({"min_depth": 2, "max_depth": 5})), None);
}

#[test]
fn score_needs_a_decay_between_zero_and_one() {
    let with = |decay: f64, prefer: PreferredPath| {
        let mut opts = opts(json!({}));
        opts.path_decay = decay;
        opts.target = Some(PathTarget { prefer, ..target() });
        check_traversal_opts(&opts).map_err(|error| error.to_string())
    };
    for decay in [0.0, 0.8, 1.0] {
        assert_eq!(with(decay, PreferredPath::Score), Ok(()), "{decay}");
    }
    for decay in [-0.1, 1.1, f64::NAN, f64::INFINITY] {
        let refused = with(decay, PreferredPath::Score).unwrap_err();
        assert!(
            refused.contains("`path_decay` is") && refused.contains("between 0 and 1"),
            "{refused}"
        );
        assert_eq!(with(decay, PreferredPath::Steps), Ok(()), "{decay}");
    }
}

#[test]
fn options_that_say_nothing_are_refused() {
    let given = |vertex: Option<&str>, prefer, unique| {
        let vertex = vertex.map(str::to_string);
        path_target(vertex, prefer, None, unique).map_err(|error| error.to_string())
    };
    assert_eq!(given(None, None, None), Ok(None));
    assert_eq!(given(None, None, Some(UniqueVertices::Global)), Ok(None));
    assert_eq!(given(Some("v/b"), None, None), Ok(Some(target())));
    assert_eq!(
        given(Some("v/b"), Some(PreferredPath::Score), None),
        Ok(Some(PathTarget {
            prefer: PreferredPath::Score,
            ..target()
        }))
    );
    let alone = given(None, Some(PreferredPath::Steps), None).unwrap_err();
    assert!(
        alone.contains("`prefer` needs a `target_vertex`"),
        "{alone}"
    );
    for unique in [UniqueVertices::Path, UniqueVertices::Global] {
        let both = given(Some("v/b"), None, Some(unique)).unwrap_err();
        assert!(both.contains("`unique_vertices`"), "{both}");
    }
}

#[test]
fn how_many_paths_is_one_to_a_hundred_and_needs_a_target() {
    let given = |vertex: Option<&str>, k| {
        let target = path_target(vertex.map(str::to_string), None, k, None);
        target.map_err(|error| error.to_string())
    };
    assert_eq!(given(Some("v/b"), Some(3)).unwrap().unwrap().k, 3);
    assert_eq!(given(Some("v/b"), None).unwrap().unwrap().k, 1);
    let alone = given(None, Some(3)).unwrap_err();
    assert!(alone.contains("`k` needs a `target_vertex`"), "{alone}");

    assert_eq!(MAX_SHORTEST_PATHS, 100);
    let with = |k: usize| refusal(json!({"target": {"vertex": "v/b", "k": k}}));
    assert_eq!(with(1), None);
    assert_eq!(with(100), None);
    for k in [0, 101, usize::MAX] {
        assert_eq!(
            with(k).unwrap(),
            format!("`k` is {k}; from 1 to 100 paths can be asked for")
        );
    }
    // What was written before there was a number asks for one path.
    let before = opts(json!({"target": {"vertex": "v/b"}}));
    assert_eq!(before.target, Some(target()));
}

#[test]
fn the_preference_is_written_in_lower_case() {
    let read = |text: &str| serde_json::from_value::<PreferredPath>(json!(text)).ok();
    assert_eq!(read("steps"), Some(PreferredPath::Steps));
    assert_eq!(read("score"), Some(PreferredPath::Score));
    assert_eq!(read("Score"), None);
    assert_eq!(opts(json!({})).target, None);
}

#[test]
fn giving_up_names_both_ends_and_the_ways_out() {
    let to = json!({"vertex": "v/b"});
    for (given, advice) in [
        (
            json!({"max_depth": 9, "target": to}),
            "lower the depth or set a minimum confidence",
        ),
        (
            json!({"max_depth": 9, "min_confidence": 0.5, "target": to,
                "edges": [{"collection": "links", "direction": "any"}, {"collection": "parts"}]}),
            "lower the depth, follow fewer edge collections, follow one direction or raise the minimum confidence",
        ),
        // The path with the fewest edges is found from both ends.
        (
            json!({"max_depth": 9, "target": {"vertex": "v/b", "prefer": "score"}}),
            "lower the depth, set a minimum confidence or set `prefer` to \"steps\"",
        ),
        // Fewer paths are the first thing to ask for.
        (
            json!({"max_depth": 9, "target": {"vertex": "v/b", "k": 3}}),
            "ask for fewer paths, lower the depth or set a minimum confidence",
        ),
        (
            json!({"max_depth": 1, "target": {"vertex": "v/b", "k": 2}}),
            "ask for fewer paths",
        ),
        // Over one edge a minimum confidence spares nothing: the edges it
        // leaves out are the ones that are looked at.
        (
            json!({"max_depth": 1, "target": {"vertex": "v/b", "prefer": "score"}}),
            "set `prefer` to \"steps\"",
        ),
        (
            json!({"max_depth": 1, "target": to}),
            "both have too many edges",
        ),
    ] {
        let opts = opts(given);
        assert_eq!(
            shortest_path_budget_exceeded("v/a", &opts).to_string(),
            format!(
                "Validation error: the search for a path from `v/a` to `v/b` has to look at more than 250000 links; {advice}"
            )
        );
    }
}

#[test]
fn too_many_documents_on_the_path_ask_for_another_path() {
    let target = json!({"vertex": "v/b", "prefer": "score"});
    for (given, advice) in [
        (
            json!({"max_depth": 9, "target": target}),
            "; lower the depth or set a minimum confidence",
        ),
        (
            json!({"max_depth": 1, "target": target}),
            "; set a minimum confidence",
        ),
        (
            json!({"max_depth": 9, "target": {"vertex": "v/b", "k": 3}}),
            "; ask for fewer paths, lower the depth or set a minimum confidence",
        ),
    ] {
        let refused = traversal_bytes_exceeded("v/a", &opts(given)).to_string();
        assert!(refused.ends_with(advice), "{refused}");
    }
}

#[test]
fn a_score_is_better_by_more_than_rounding() {
    // The same product in another order.
    let (one, other) = (0.64 * 0.8 * 0.512 * 0.8, 0.64 * 0.8 * 0.8 * 0.8 * 0.8 * 0.8);
    assert_ne!(one, other);
    assert!(!is_better_score(one, other) && !is_better_score(other, one));
    for (better, worse) in [
        (0.5184, 0.518),
        (1e-9, 9.999e-10),
        (1e-300, 0.0),
        (1.0, 0.999_999),
        (1.0, 1.0 - 1e-12),
    ] {
        assert!(is_better_score(better, worse), "{better} {worse}");
        assert!(!is_better_score(worse, better), "{better} {worse}");
    }
    assert!(!is_better_score(0.0, 0.0));
    // A hundred factors leave more than the last digit open.
    assert!(!is_better_score(1.0, 1.0 - 4e-14) && !is_better_score(1.0 - 4e-14, 1.0));
}
