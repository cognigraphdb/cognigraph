//! Reading a row's sources again, after somebody else has changed the
//! document the row was going to write.

use std::collections::HashSet;

use cognigraph_core::PredicateOp;
use serde_json::Value;

use crate::ast::{BinaryOp, Expr, MutationClause, ObjectField, is_synthetic_var};
use crate::planner::{LogicalPlan, PlanOp, PlanSource};

use super::Env;
use super::eval::eval_expr;
use super::run::{RunCx, SiteFilter};

/// Whether the body reads documents of `collection`. A traversal may reach
/// a vertex of any collection.
pub(super) fn reads(plan: &LogicalPlan, collection: &str) -> bool {
    ops_read(&plan.body, collection)
}

fn ops_read(ops: &[PlanOp], target: &str) -> bool {
    ops.iter().any(|op| match op {
        PlanOp::For { source, .. } => match source {
            PlanSource::CollectionScan { collection }
            | PlanSource::VectorSearch { collection, .. }
            | PlanSource::TextSearch { collection, .. } => collection == target,
            PlanSource::Traversal { .. } => true,
            PlanSource::VarRef(_) | PlanSource::Expression(_) => false,
        },
        PlanOp::LetSubquery { plan, .. } => reads(plan, target),
        PlanOp::Let(_) | PlanOp::Filter(_) | PlanOp::Collect(_) => false,
    })
}

/// The one `FOR` of a mutation's body, which is empty without it. Before it
/// come only the subqueries its source is made of.
fn source(plan: &LogicalPlan) -> Option<(usize, &str, &PlanSource)> {
    plan.body.iter().enumerate().find_map(|(at, op)| match op {
        PlanOp::For { var, source } => Some((at, var.as_str(), source)),
        _ => None,
    })
}

/// Whether the rows come from a list that changes with the documents of
/// `collection`, such as the first free jobs: another row may take the place
/// of one that does not belong to it any more. The shortest path to a target
/// is a list of one. A scan and any other traversal have no such places: they
/// give every document there is.
pub(super) fn is_list(plan: &LogicalPlan, collection: &str) -> bool {
    source(plan).is_some_and(|(at, _, source)| {
        let gives_all = match source {
            PlanSource::CollectionScan { .. } => true,
            PlanSource::Traversal { ends, .. } => ends.target.is_none(),
            _ => false,
        };
        !gives_all && ops_read(&plan.body[..=at], collection)
    })
}

/// The plan for only one row of a statement.
pub(super) struct Pinned {
    pub plan: LogicalPlan,
    /// The collection and key of the document the row is of.
    pub document: Option<(String, String)>,
}

/// The plan for only the row that `env` is of: its document or item is
/// read again, not the whole source. `None` when the row does not say where
/// it is from.
pub(super) fn pin(plan: &LogicalPlan, collection: &str, env: &Env) -> Option<Pinned> {
    let (at, var, source) = source(plan)?;
    let item: &Value = env.get(var)?;
    let only = |var: &str, item: &Value, field: &str| {
        Some(PlanOp::Filter(Expr::Binary {
            left: Box::new(Expr::Identifier(vec![var.into(), field.into()])),
            op: BinaryOp::Eq,
            right: Box::new(Expr::String(item.get(field)?.as_str()?.into())),
        }))
    };
    let mut pinned = plan.clone();
    let mut is_document = true;
    match source {
        PlanSource::CollectionScan { .. }
        | PlanSource::VectorSearch { .. }
        | PlanSource::TextSearch { .. } => pinned.body.insert(at + 1, only(var, item, "_key")?),
        PlanSource::Traversal { edge_var, .. } => {
            pinned.body.insert(at + 1, only(var, item, "_id")?);
            // A deleted vertex still has its `_id`, but nothing else.
            if let Some(there) = only(var, item, "_key") {
                pinned.body.insert(at + 1, there);
            }
            // Each path to the vertex is a row.
            if let Some(edge) = env.get(edge_var) {
                pinned.body.insert(at + 1, only(edge_var, edge, "_id")?);
            }
        }
        PlanSource::VarRef(_) | PlanSource::Expression(_)
            if !ops_read(&plan.body[..at], collection) =>
        {
            pinned.body[at] = PlanOp::For {
                var: var.into(),
                source: PlanSource::Expression(Expr::Array(vec![literal(item)])),
            };
            pinned.body.drain(..at);
            is_document = false;
        }
        PlanSource::VarRef(_) | PlanSource::Expression(_) => {
            let list = match source {
                PlanSource::VarRef(name) => name,
                PlanSource::Expression(Expr::Identifier(path)) if path.len() == 1 => &path[0],
                _ => return None,
            };
            let (list, from) = pinned.body[..at].iter_mut().find_map(|op| match op {
                PlanOp::LetSubquery { name, plan, .. } if name == list => {
                    let from = documents_of(plan)?.to_string();
                    Some((plan, from))
                }
                _ => None,
            })?;
            list.body.insert(1, only(&from, item, "_key")?);
            // The document had its place in them when the row was made.
            list.sort = None;
            list.limit = None;
        }
    }
    let id = item.get("_id").and_then(Value::as_str);
    let document = id
        .filter(|_| is_document && item.get("_key").is_some())
        .and_then(|id| id.split_once('/'))
        .map(|(collection, key)| (collection.to_string(), key.to_string()));
    Some(Pinned {
        plan: pinned,
        document,
    })
}

/// The variable of a subquery that gives documents of one collection as
/// they are.
fn documents_of(plan: &LogicalPlan) -> Option<&str> {
    let (first, rest) = plan.body.split_first()?;
    let PlanOp::For {
        var,
        source: PlanSource::CollectionScan { .. },
    } = first
    else {
        return None;
    };
    let plain = plan.deferred_start.is_none()
        && rest
            .iter()
            .all(|op| matches!(op, PlanOp::Filter(_) | PlanOp::Let(_)));
    let whole = matches!(&plan.projection, Some(Expr::Identifier(path)) if path == std::slice::from_ref(var));
    (plain && whole).then_some(var)
}

fn literal(value: &Value) -> Expr {
    match value {
        Value::Null => Expr::Null,
        Value::Bool(value) => Expr::Bool(*value),
        Value::Number(value) => Expr::Number(value.clone()),
        Value::String(value) => Expr::String(value.clone()),
        Value::Array(items) => Expr::Array(items.iter().map(literal).collect()),
        Value::Object(fields) => Expr::Object(
            fields
                .iter()
                .map(|(name, value)| ObjectField {
                    name: name.clone(),
                    value: literal(value),
                })
                .collect(),
        ),
    }
}

/// Whether what `plan` has just read of `collection` may show the statement's
/// own writes. It does not if every read names the keys it wants, and the
/// statement has written none of them. `env` is the row that was refused,
/// `gone` says that it was not found again.
pub(super) fn own_writes_are_read(
    plan: &LogicalPlan,
    collection: &str,
    env: &Env,
    cx: &RunCx<'_>,
    written: &HashSet<String>,
    gone: bool,
) -> bool {
    if written.is_empty() {
        return false;
    }
    let Some(Ok(state)) = cx.analyze.as_ref().map(|state| state.lock()) else {
        return true;
    };
    let own_document = |var: &str| {
        let id = env.get(var).and_then(|item| item.get("_id")?.as_str());
        id.and_then(|id| id.split_once('/'))
            .is_none_or(|(from, key)| from == collection && written.contains(key))
    };
    // Of a pinned search or traversal only the row's own item is used.
    let own_item = source(plan).is_none_or(|(_, var, _)| own_document(var));
    let mut site = 0;
    let mut own = false;
    visit_sources(plan, true, &mut |source, top| {
        let filter = state.filters.get(&site);
        site += 1;
        own |= match source {
            PlanSource::CollectionScan { collection: from } => {
                from == collection
                    && filter
                        .and_then(wanted_keys)
                        .is_none_or(|mut keys| keys.any(|key| written.contains(key)))
            }
            PlanSource::VectorSearch {
                collection: from, ..
            }
            // What was written may have moved the row out of the best hits.
            | PlanSource::TextSearch {
                collection: from, ..
            } => from == collection && (!top || own_item || gone),
            // One step leads over the row's edge, more over what is between.
            PlanSource::Traversal {
                edges,
                edge_var,
                path_var,
                min_depth: 1,
                max_depth: 1,
                ..
            } if top && is_synthetic_var(path_var) => {
                own_item
                    || edges.iter().any(|edge| edge.collection == collection)
                        && own_document(edge_var)
            }
            PlanSource::Traversal { .. } => true,
            PlanSource::VarRef(_) | PlanSource::Expression(_) => false,
        };
    });
    own
}

/// Every source in the order of its site number.
fn visit_sources(plan: &LogicalPlan, top: bool, visit: &mut impl FnMut(&PlanSource, bool)) {
    for op in &plan.body {
        match op {
            PlanOp::For { source, .. } => visit(source, top),
            PlanOp::LetSubquery { plan, .. } => visit_sources(plan, false, visit),
            PlanOp::Let(_) | PlanOp::Filter(_) | PlanOp::Collect(_) => {}
        }
    }
}

/// The keys a scan was limited to.
fn wanted_keys(filter: &SiteFilter) -> Option<impl Iterator<Item = &str>> {
    filter.predicates.iter().find_map(|predicate| {
        if predicate.path != ["_key"] {
            return None;
        }
        let keys = match (predicate.op, &predicate.value) {
            (PredicateOp::Eq, value) => std::slice::from_ref(value),
            (PredicateOp::In, Value::Array(values)) => values,
            _ => return None,
        };
        Some(keys.iter().filter_map(Value::as_str))
    })
}

/// What a row asks for: the values of the mutation's expressions, the key or
/// the search first. One that cannot be evaluated has none.
pub(super) fn asked(mutation: &MutationClause, env: &Env, cx: &RunCx<'_>) -> Vec<Option<Value>> {
    let exprs = match mutation {
        MutationClause::Insert { doc, .. } => vec![doc],
        MutationClause::Update { key, with, .. } | MutationClause::Replace { key, with, .. } => {
            vec![key, with]
        }
        MutationClause::Remove { key, .. } => vec![key],
        MutationClause::Upsert {
            search,
            insert,
            update,
            ..
        } => vec![search, insert, update],
    };
    exprs
        .into_iter()
        .map(|expr| eval_expr(expr, env, &cx.eval()).ok())
        .collect()
}
