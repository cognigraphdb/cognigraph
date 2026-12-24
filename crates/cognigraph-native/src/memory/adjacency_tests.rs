//! The adjacency index after changes is the one its rows would build, and a
//! copy taken before them stays as it was.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{AdjacencyIndex, EdgeChange};

/// (vertex, outbound) → (edge key, the vertex at the other end, confidence).
pub(in crate::memory) type Lists = BTreeMap<(String, bool), Vec<(String, Option<String>, f64)>>;

impl AdjacencyIndex {
    /// Everything it holds. A vertex without edges would show as an empty
    /// list, and an edge known by its key only as a missing one.
    pub(in crate::memory) fn lists(&self) -> Lists {
        let mut lists = Lists::new();
        let mut listed = 0;
        for (vertex, edges) in self.vertices.iter() {
            assert!(!(edges.outbound.is_empty() && edges.inbound.is_empty()));
            for (outbound, list) in [(true, &edges.outbound), (false, &edges.inbound)] {
                let shown = |edge: &super::Neighbor| {
                    let end = edge.vertex.as_deref().map(str::to_string);
                    (edge.key.to_string(), end, edge.confidence)
                };
                listed += list.len();
                if !list.is_empty() {
                    lists.insert(
                        (vertex.to_string(), outbound),
                        list.iter().map(shown).collect(),
                    );
                }
            }
        }
        let ends = |(_, edge): (_, &super::Edge)| {
            usize::from(edge.from.is_some()) + usize::from(edge.to.is_some())
        };
        assert_eq!(self.edges.iter().map(ends).sum::<usize>(), listed);
        assert_eq!(self.edges.iter().count(), self.len());
        lists
    }
}

pub(in crate::memory) fn built(rows: &BTreeMap<String, Value>) -> AdjacencyIndex {
    let mut index = AdjacencyIndex::default();
    for (key, edge) in rows {
        index.add(key, edge);
    }
    index
}

fn put(key: &str, edge: &Value) -> EdgeChange {
    EdgeChange::put(key, edge)
}

fn edge(from: &str, to: &str) -> Value {
    json!({"_from": from, "_to": to})
}

/// Applies `changes` to an index of `rows` and to the rows, and compares.
fn check(rows: &[(&str, Value)], changes: &[(&str, Option<Value>)]) -> Lists {
    let mut rows: BTreeMap<String, Value> = rows
        .iter()
        .map(|(key, edge)| (key.to_string(), edge.clone()))
        .collect();
    let mut index = built(&rows);
    let (copy, before) = (index.clone(), index.lists());
    let mut applied = Vec::new();
    for (key, edge) in changes {
        match edge {
            Some(edge) => {
                rows.insert(key.to_string(), edge.clone());
                applied.push(put(key, edge));
            }
            None => {
                rows.remove(*key);
                applied.push(EdgeChange::delete(key));
            }
        }
    }
    index.apply(applied);
    assert_eq!(index.lists(), built(&rows).lists(), "{changes:?}");
    assert_eq!(copy.lists(), before, "the copy changed: {changes:?}");
    index.lists()
}

#[test]
fn a_change_of_one_edge_leaves_the_index_its_rows_build() {
    let rows = [
        ("b", edge("v/1", "v/2")),
        ("d", edge("v/1", "v/3")),
        ("f", edge("v/3", "v/1")),
    ];
    // In front of, between and after the others, and in place of one.
    for key in ["a", "b", "c", "d", "e", "f", "g"] {
        for to in ["v/1", "v/2", "v/new"] {
            check(&rows, &[(key, Some(edge("v/1", to)))]);
            check(&rows, &[(key, Some(edge(to, "v/1")))]);
        }
        check(&rows, &[(key, None)]);
    }
    let sure = json!({"_from": "v/1", "_to": "v/2", "confidence": 0.25});
    let lists = check(&rows, &[("b", Some(sure))]);
    assert_eq!(lists[&("v/1".to_string(), true)][0].2, 0.25);
}

#[test]
fn the_last_change_of_a_key_is_the_one_that_holds() {
    let rows = [("k", edge("v/1", "v/2"))];
    let to = |to: &str| Some(edge("v/1", to));
    check(&rows, &[("k", to("v/3")), ("k", None)]);
    check(&rows, &[("k", None), ("k", to("v/3"))]);
    check(&rows, &[("k", None), ("k", to("v/2"))]);
    check(&rows, &[("k", to("v/3")), ("k", to("v/2"))]);
    check(&rows, &[("n", to("v/3")), ("n", None)]);
    let all_gone = check(&rows, &[("k", None)]);
    assert!(all_gone.is_empty());
}

#[test]
fn an_edge_without_one_or_both_ends_is_listed_where_it_has_one() {
    let half = |end: &str| json!({ end: "v/1" });
    let rows = [
        ("from", half("_from")),
        ("to", half("_to")),
        ("none", json!({"n": 1})),
        ("number", json!({"_from": 1, "_to": "v/1"})),
    ];
    check(&rows, &[]);
    for (key, _) in &rows {
        check(&rows, &[(key, None)]);
        check(&rows, &[(key, Some(edge("v/1", "v/2")))]);
        check(&rows, &[(key, Some(json!({})))]);
    }
    check(&[("k", edge("v/1", "v/2"))], &[("k", Some(half("_to")))]);
}

#[test]
fn a_loop_is_listed_once_each_way() {
    let rows = [("k", edge("v/1", "v/1"))];
    check(&rows, &[("k", Some(edge("v/1", "v/2")))]);
    check(&rows, &[("l", Some(edge("v/1", "v/1")))]);
    check(&rows, &[("k", None)]);
}

/// Random writes over few vertices and few keys, so that lists are long and
/// most keys are written more than once in one go.
#[test]
fn random_changes_leave_the_index_their_rows_build() {
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut below = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let mut rows: BTreeMap<String, Value> = BTreeMap::new();
    let mut index = AdjacencyIndex::default();
    for round in 0..400 {
        let copy = (round % 3 == 0).then(|| (index.clone(), index.lists()));
        let mut changes = Vec::new();
        let many = [1, 3, 40][below(3) as usize];
        for _ in 0..many {
            let key = format!("k{}", below(120));
            if below(3) == 0 {
                rows.remove(&key);
                changes.push(EdgeChange::delete(&key));
            } else {
                let mut doc = edge(&format!("v/{}", below(6)), &format!("v/{}", below(40)));
                if below(4) == 0 {
                    doc["confidence"] = json!(below(10) as f64 / 10.0);
                }
                if below(9) == 0 {
                    doc.as_object_mut().unwrap().remove("_to");
                }
                changes.push(put(&key, &doc));
                rows.insert(key, doc);
            }
        }
        index.apply(changes);
        assert_eq!(index.lists(), built(&rows).lists(), "round {round}");
        if let Some((copy, before)) = copy {
            assert_eq!(copy.lists(), before, "round {round}");
        }
    }
}

/// A write to one vertex copies its part of a shared index, not the whole.
#[test]
fn a_change_copies_only_the_parts_it_touches() {
    let rows = (0..5_000).map(|i| {
        let ends = edge(&format!("v/{i}"), &format!("w/{i}"));
        (format!("k{i}"), ends)
    });
    let mut index = built(&rows.collect());
    let before = index.clone();
    index.apply(vec![put("new", &edge("v/7", "w/9"))]);
    let copied = index.vertices.unshared_with(&before.vertices);
    assert_eq!(copied, 2);
    assert_eq!(index.edges.unshared_with(&before.edges), 1);
    // The names are spread over the parts.
    let most = before.vertices.0.iter().map(|part| part.len()).max();
    assert!(most.unwrap() < 200, "{most:?} of 10,000 in one part");
}

#[test]
fn a_write_that_moves_nothing_copies_nothing() {
    let mut index = built(&[("k".to_string(), edge("v/1", "v/2"))].into());
    let before = index.clone();
    let mut same = edge("v/1", "v/2");
    same["note"] = json!("changed");
    index.apply(vec![put("k", &same), EdgeChange::delete("absent")]);
    assert_eq!(index.vertices.unshared_with(&before.vertices), 0);
    assert_eq!(index.edges.unshared_with(&before.edges), 0);
}
