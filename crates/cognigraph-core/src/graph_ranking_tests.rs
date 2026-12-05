//! Ranking keys computed once per edge order edges exactly as the per-comparison
//! ranking did, including ties broken by case-insensitive names.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use super::{EdgeSelectOpts, GraphEdge, relation_score, select_graph_edges};

/// The ordering as it was computed on every comparison, kept as the oracle.
fn reference_cmp(
    a: &GraphEdge,
    b: &GraphEdge,
    seeds: &HashSet<String>,
    boosts: &HashMap<String, f64>,
) -> Ordering {
    let seed = |e: &GraphEdge| {
        usize::from(seeds.contains(&e.source)) + usize::from(seeds.contains(&e.target))
    };
    let evidence = |e: &GraphEdge| usize::from(!e.evidence_chunk_id.is_empty());
    relation_score(&b.relation, boosts)
        .partial_cmp(&relation_score(&a.relation, boosts))
        .unwrap_or(Ordering::Equal)
        .then_with(|| seed(b).cmp(&seed(a)))
        .then_with(|| evidence(b).cmp(&evidence(a)))
        .then_with(|| a.source.to_lowercase().cmp(&b.source.to_lowercase()))
        .then_with(|| a.relation.to_lowercase().cmp(&b.relation.to_lowercase()))
        .then_with(|| a.target.to_lowercase().cmp(&b.target.to_lowercase()))
}

fn edges() -> Vec<GraphEdge> {
    let relations = [
        "MENTIONS",
        "mentions",
        "CO_OCCURS_WITH",
        "HAS_CHUNK",
        "Treats",
        "treats",
        "CAUSES",
    ];
    let names = ["Alpha", "alpha", "Beta", "BETA", "gamma", "Delta"];
    (0..600)
        .map(|i| GraphEdge {
            source: names[i % names.len()].to_string(),
            relation: relations[(i / 3) % relations.len()].to_string(),
            target: names[(i * 7 + 1) % names.len()].to_string(),
            evidence_chunk_id: if i % 4 == 0 {
                String::new()
            } else {
                format!("c{}", i % 5)
            },
        })
        .collect()
}

#[test]
fn selection_matches_the_per_comparison_ranking_on_ties_and_mixed_case() {
    let edges = edges();
    let seeds: HashSet<String> = ["alpha".to_string(), "BETA".to_string()].into();
    for boosts in [
        HashMap::new(),
        HashMap::from([
            ("TREATS".to_string(), 50.0),
            ("MENTIONS".to_string(), 200.0),
        ]),
    ] {
        for opts in [
            EdgeSelectOpts::default(),
            EdgeSelectOpts {
                limit: 400,
                low_signal_limit: 400,
                low_signal_per_entity: 400,
            },
            EdgeSelectOpts {
                limit: 30,
                low_signal_limit: 3,
                low_signal_per_entity: 1,
            },
        ] {
            // Unlimited selection exposes the full order; it must equal the
            // reference stable sort of the deduplicated input.
            let mut seen = HashSet::new();
            let mut expected: Vec<&GraphEdge> = edges.iter().filter(|e| seen.insert(*e)).collect();
            expected.sort_by(|a, b| reference_cmp(a, b, &seeds, &boosts));
            let picked = select_graph_edges(&edges, &seeds, &boosts, &opts);
            if opts.limit == 400 {
                let expected_semantic: Vec<&GraphEdge> = expected.clone();
                let mut keys = HashSet::new();
                let expected: Vec<GraphEdge> = expected_semantic
                    .into_iter()
                    .filter(|e| {
                        keys.insert((
                            e.source.clone(),
                            e.relation.clone(),
                            e.target.clone(),
                            super::is_low_signal(&e.relation).then(|| e.evidence_chunk_id.clone()),
                        ))
                    })
                    .take(400)
                    .cloned()
                    .collect();
                assert_eq!(picked, expected);
            }
            // Every selection is a subsequence of the reference order.
            let mut position = 0;
            for edge in &picked {
                let found = expected[position..].iter().position(|e| *e == edge);
                assert!(found.is_some(), "{edge:?} out of reference order");
                position += found.unwrap() + 1;
            }
        }
    }
}
