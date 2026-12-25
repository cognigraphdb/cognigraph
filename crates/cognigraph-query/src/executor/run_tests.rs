//! A join binds the inner site's documents by pointer: every row that binds
//! the same document points at the one the site holds, whichever way the
//! inner `FOR` expands. The memory meter cannot tell a copy from a pointer
//! once the rows exist, so these look at the bindings themselves.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};

use super::{
    ExpandOpts, Materialized, RunCx, SiteRows, TraversalHit, TraversalSource, binding_weight,
    expand_for, hits_weight, weight,
};
use crate::ast::Expr;
use crate::executor::{Binding, Deadline, Env, ExecutionBudget};
use crate::planner::PlanSource;

fn outer_rows(keys: &[Value]) -> Vec<Env> {
    keys.iter()
        .map(|k| {
            let mut env = Env::new();
            env.insert("a".into(), json!({"k": k}).into());
            env
        })
        .collect()
}

fn inner_docs() -> Vec<Value> {
    inner_docs_with(json!("x"))
}

fn inner_docs_with(k: Value) -> Vec<Value> {
    vec![
        json!({"_key": "b0", "k": k, "pad": "p".repeat(64)}),
        json!({"_key": "b1", "k": k, "pad": "p".repeat(64)}),
    ]
}

fn scan() -> PlanSource {
    PlanSource::CollectionScan {
        collection: "inner".into(),
    }
}

/// The pointer each row binds `b` to; panics on a copied value.
fn pointers(rows: &[Env]) -> Vec<Arc<Value>> {
    rows.iter()
        .map(|row| match row.get("b") {
            Some(Binding::Row(doc)) => Arc::clone(doc),
            other => panic!("`b` is not held by pointer: {other:?}"),
        })
        .collect()
}

/// Rows built from different outer rows point at the same document.
fn assert_shared(rows: &[Env], docs_per_outer: usize) {
    let held = pointers(rows);
    assert_eq!(held.len(), 2 * docs_per_outer);
    for i in 0..docs_per_outer {
        assert!(
            Arc::ptr_eq(&held[i], &held[i + docs_per_outer]),
            "row {i} and row {} hold different copies",
            i + docs_per_outer
        );
    }
}

fn expand(
    rows: Vec<Env>,
    materialized: &mut Materialized,
    correlated_eq: Option<&(Vec<String>, &Expr)>,
    single_pass: bool,
) -> Vec<Env> {
    let bind_vars = HashMap::new();
    let cx = RunCx::new(&bind_vars, Deadline::none(), &ExecutionBudget::unlimited());
    expand_for(
        "b",
        &scan(),
        0,
        rows,
        materialized,
        &cx,
        ExpandOpts {
            single_pass,
            correlated_eq,
        },
    )
    .unwrap()
}

#[test]
fn a_cross_product_binds_each_inner_document_by_pointer() {
    let mut materialized: Materialized = HashMap::from([(0, SiteRows::Docs(inner_docs()))]);
    let rows = expand(
        outer_rows(&[json!("x"), json!("x")]),
        &mut materialized,
        None,
        false,
    );
    assert_shared(&rows, 2);
    // The site keeps the documents the rows point at.
    let Some(SiteRows::SharedDocs(site)) = materialized.get(&0) else {
        panic!("the site was not converted once");
    };
    assert!(Arc::ptr_eq(&site[0], &pointers(&rows)[0]));
}

#[test]
fn a_cross_product_reuses_a_site_it_already_converted() {
    let mut materialized: Materialized = HashMap::from([(0, SiteRows::Docs(inner_docs()))]);
    let first = expand(outer_rows(&[json!("x")]), &mut materialized, None, false);
    let second = expand(outer_rows(&[json!("x")]), &mut materialized, None, false);
    for (a, b) in pointers(&first).iter().zip(pointers(&second).iter()) {
        assert!(Arc::ptr_eq(a, b), "a second expansion copied the site");
    }
}

#[test]
fn the_join_index_binds_each_inner_document_by_pointer() {
    let mut materialized: Materialized = HashMap::from([(0, SiteRows::Docs(inner_docs()))]);
    let value = Expr::Identifier(vec!["a".into(), "k".into()]);
    let hint = (vec!["k".to_string()], &value);
    let rows = expand(
        outer_rows(&[json!("x"), json!("x")]),
        &mut materialized,
        Some(&hint),
        false,
    );
    assert_shared(&rows, 2);
}

#[test]
fn a_join_on_a_number_shares_its_documents_too() {
    let mut materialized: Materialized =
        HashMap::from([(0, SiteRows::Docs(inner_docs_with(json!(1.0))))]);
    let value = Expr::Identifier(vec!["a".into(), "k".into()]);
    let hint = (vec!["k".to_string()], &value);
    let rows = expand(
        outer_rows(&[json!(1), json!(1)]),
        &mut materialized,
        Some(&hint),
        false,
    );
    assert_shared(&rows, 2);
}

#[test]
fn the_first_scan_moves_its_documents_and_converts_nothing() {
    let mut materialized: Materialized = HashMap::from([(0, SiteRows::Docs(inner_docs()))]);
    let rows = expand(vec![Env::new()], &mut materialized, None, true);
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| matches!(row.get("b"), Some(Binding::Owned(_)))),
        "the single-pass scan should move its documents, not wrap them"
    );
    assert!(materialized.is_empty(), "the site was moved out");
}

#[test]
fn a_materialized_traversal_binds_its_vertices_by_pointer() {
    let site: Vec<Env> = inner_docs()
        .into_iter()
        .map(|doc| {
            let mut env = Env::new();
            env.insert("b".into(), doc.into());
            env
        })
        .collect();
    let mut materialized: Materialized = HashMap::from([(0, SiteRows::Envs(site))]);
    let bind_vars = HashMap::new();
    let cx = RunCx::new(&bind_vars, Deadline::none(), &ExecutionBudget::unlimited());
    let source = PlanSource::Traversal {
        edge_var: "e".into(),
        path_var: "p".into(),
        min_depth: 1,
        max_depth: 1,
        start: Expr::String("hubs/h".into()),
        edges: vec![outbound("links")],
        options: Vec::new(),
    };
    let rows = expand_for(
        "b",
        &source,
        0,
        outer_rows(&[json!("x"), json!("x")]),
        &mut materialized,
        &cx,
        ExpandOpts {
            single_pass: false,
            correlated_eq: None,
        },
    )
    .unwrap();
    assert_shared(&rows, 2);
}

/// Bytes a two-row join over the two inner documents charges, read from a
/// meter that has a limit and so counts.
fn charged(keys: &[Value], correlated_eq: Option<&(Vec<String>, &Expr)>) -> u64 {
    let docs = inner_docs_with(keys[0].clone());
    let mut materialized: Materialized = HashMap::from([(0, SiteRows::Docs(docs))]);
    let bind_vars = HashMap::new();
    let budget = ExecutionBudget {
        max_memory_bytes: Some(u64::MAX / 2),
        ..ExecutionBudget::unlimited()
    };
    let cx = RunCx::new(&bind_vars, Deadline::none(), &budget);
    let rows = expand_for(
        "b",
        &scan(),
        0,
        outer_rows(keys),
        &mut materialized,
        &cx,
        ExpandOpts {
            single_pass: false,
            correlated_eq,
        },
    )
    .unwrap();
    assert_eq!(rows.len(), 4);
    cx.memory.mark()
}

#[test]
fn a_joined_row_is_charged_its_variables_not_the_document_again() {
    // Each of the four rows holds `a` and `b` by pointer: one binding each.
    // The documents themselves were charged when the site was fetched.
    let expected = 4 * (binding_weight("a") + binding_weight("b"));
    let value = Expr::Identifier(vec!["a".into(), "k".into()]);
    let hint = (vec!["k".to_string()], &value);
    assert_eq!(
        charged(&[json!("x"), json!("x")], None),
        expected,
        "cross product"
    );
    assert_eq!(
        charged(&[json!("x"), json!("x")], Some(&hint)),
        expected,
        "join index"
    );
    assert_eq!(
        charged(&[json!(1), json!(1)], Some(&hint)),
        expected,
        "join index on a number"
    );
}

/// Two hits that end at one vertex, for every start. `counted` says whether
/// the source has charged what it keeps.
struct Hits {
    kept: Arc<Vec<TraversalHit>>,
    counted: bool,
}

impl TraversalSource for Hits {
    fn get(
        &self,
        _site: usize,
        _start: &str,
        _opts: &cognigraph_core::TraversalOpts,
    ) -> Result<Option<Arc<Vec<TraversalHit>>>, crate::ExecutionError> {
        Ok(Some(Arc::clone(&self.kept)))
    }
    fn counts_hits(&self) -> bool {
        self.counted
    }
}

fn outbound(collection: &str) -> crate::ast::EdgeSource {
    crate::ast::EdgeSource {
        collection: collection.into(),
        direction: crate::ast::Direction::Outbound,
    }
}

/// Expand `FOR b, e IN … OUTBOUND a.k edges` over two outer rows. Returns the
/// rows and what the memory meter retained for them.
fn expand_traversal(source: &Hits) -> (Vec<Env>, u64) {
    let bind_vars = HashMap::new();
    let cx = RunCx::new(&bind_vars, Deadline::none(), &ExecutionBudget::default())
        .with_traversals(source);
    let opts = cognigraph_core::TraversalOpts {
        max_depth: 1,
        min_depth: 1,
        edges: vec![cognigraph_core::EdgeSource::new(
            "edges",
            cognigraph_core::Direction::Outbound,
        )],
        min_confidence: None,
        path_decay: 1.0,
        unique_vertices: Default::default(),
    };
    let mut materialized: Materialized = HashMap::from([(
        0,
        SiteRows::CorrelatedTraversal {
            opts,
            bind_edge: true,
            bind_path: false,
        },
    )]);
    let rows = expand_for(
        "b",
        &PlanSource::Traversal {
            edge_var: "e".into(),
            path_var: "p".into(),
            min_depth: 1,
            max_depth: 1,
            start: Expr::Identifier(vec!["a".into(), "k".into()]),
            edges: vec![outbound("edges")],
            options: Vec::new(),
        },
        0,
        outer_rows(&[json!("v/1"), json!("v/2")]),
        &mut materialized,
        &cx,
        ExpandOpts {
            single_pass: false,
            correlated_eq: None,
        },
    )
    .unwrap();
    (rows, cx.memory.mark())
}

#[test]
fn a_correlated_traversal_binds_its_hits_by_pointer_and_counts_them_once() {
    let vertex = Arc::new(json!({"_key": "far", "pad": "p".repeat(64)}));
    let edges = [json!({"_key": "e0"}), json!({"_key": "e1"})];
    let kept = Arc::new(
        edges
            .iter()
            .map(|edge| TraversalHit {
                vertex: Arc::clone(&vertex),
                edge: Some(Arc::new(edge.clone())),
                path: None,
            })
            .collect::<Vec<_>>(),
    );
    let values = weight(&vertex) + edges.iter().map(weight).sum::<u64>();
    assert_eq!(hits_weight(&kept, true, false), values);
    assert_eq!(hits_weight(&kept, false, false), weight(&vertex));

    let source = |counted| Hits {
        kept: Arc::clone(&kept),
        counted,
    };
    let (rows, counted) = expand_traversal(&source(true));
    assert_shared(&rows, 2);
    assert!(Arc::ptr_eq(&pointers(&rows)[0], &vertex));
    assert_eq!(*rows[1]["e"], edges[1]);
    assert!(rows.iter().all(|row| !row.contains_key("p")));
    // A row costs its bindings: the outer `a`, then `b` and `e`.
    assert_eq!(counted, 4 * 3 * binding_weight("b"));
    // A source that computes its hits for each row has not counted them, so
    // the rows that hold them do: once per outer row.
    let (_, fresh) = expand_traversal(&source(false));
    assert_eq!(fresh, counted + 2 * values);
}
