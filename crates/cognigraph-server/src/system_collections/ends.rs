//! What may be told of the ends of edges without showing the edges.

use cognigraph_core::{FieldPredicate, PredicateOp, Summary};

use super::deny_system_vertex;

fn is_end(path: &[String]) -> bool {
    matches!(path.first().map(String::as_str), Some("_from" | "_to"))
}

/// Whether an answer to `wanted` could tell a caller which hidden document an
/// edge names: the least or greatest end is one of them, and a count for one
/// tells that it is there. An edge that is read is looked at instead.
pub(super) fn tells_of_an_end(predicates: &[FieldPredicate], wanted: &[Summary]) -> bool {
    let is_open = |predicate: &FieldPredicate| {
        let named = predicate.value.as_str();
        predicate.op != PredicateOp::Eq || named.is_none_or(|id| deny_system_vertex(id).is_err())
    };
    asks_for_an_end(wanted) || predicates.iter().any(|p| is_end(&p.path) && is_open(p))
}

pub(super) fn asks_for_an_end(wanted: &[Summary]) -> bool {
    wanted.iter().any(|summary| match summary {
        Summary::Min(path) | Summary::Max(path) => is_end(path),
        Summary::Count => false,
    })
}

/// Whether the comparison is one whose answer always needs the edges.
pub(super) fn needs_the_edges(path: &[String], op: PredicateOp) -> bool {
    is_end(path) && op != PredicateOp::Eq
}
