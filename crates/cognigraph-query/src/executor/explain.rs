//! EXPLAIN: a static, engine-independent description of the logical plan
//! and its pushdown decisions. Never touches data, never resolves bind
//! variables — both executors return the identical document, so the
//! dual-engine corpus can pin EXPLAIN output like any other query.

use serde_json::{Value, json};

use crate::ast::{CollectClause, MutationClause};
use crate::planner::{LogicalPlan, PlanOp, PlanSource};

use super::join_values::{Scope, join_paths};
use super::materialize::is_synthetic_var;
use super::pushdown::{ScanPushdown, analyze_scan, traversal_min_confidence, vector_threshold};
use super::run::AnalyzeState;
use super::top_k::{render_limit_pushdown, render_option, render_top_k};
use super::traversal_ends::is_correlated;
use super::{ExecutionError, validation};
use crate::search_options::{self, TEXT_SEARCH, VECTOR_SEARCH};
use crate::traversal_options;

pub(super) fn explain_plan(plan: &LogicalPlan) -> Result<Vec<Value>, ExecutionError> {
    let mut sources = Vec::new();
    let mut pipeline = Vec::new();
    describe_plan(plan, None, 0, &mut sources, &mut pipeline)?;

    if let Some(mutation) = &plan.mutation {
        pipeline.push(mutation_desc(mutation));
    }
    if plan.projection.is_some() {
        pipeline.push(if plan.distinct {
            "RETURN DISTINCT".into()
        } else {
            "RETURN".into()
        });
    }

    Ok(vec![json!({
        "sources": sources,
        "pipeline": pipeline,
        "bind_vars": plan.bind_vars,
    })])
}

/// Marks an op the planner moved past SORT/LIMIT (move-calculations-down).
fn deferred_note(plan: &LogicalPlan, index: usize) -> &'static str {
    match plan.deferred_start {
        Some(start) if index >= start => " [deferred past LIMIT]",
        _ => "",
    }
}

/// Walk one plan level: body ops into `pipeline` strings, every For source
/// into `sources` (pre-order over subqueries, matching execution's site
/// numbering; `depth` marks subquery nesting, `outer` where it stands).
fn describe_plan(
    plan: &LogicalPlan,
    outer: Option<&Scope<'_, '_>>,
    depth: usize,
    sources: &mut Vec<Value>,
    pipeline: &mut Vec<String>,
) -> Result<(), ExecutionError> {
    let first_site = sources.len();
    for (index, op) in plan.body.iter().enumerate() {
        let scope = Scope::at(plan, index, first_site, outer);
        match op {
            PlanOp::For { var, source } => {
                sources.push(describe_source(&scope, index, var, source, depth)?);
                pipeline.push(format!("FOR {var}"));
            }
            PlanOp::Let(let_clause) => pipeline.push(format!(
                "LET {}{}",
                let_clause.name,
                deferred_note(plan, index)
            )),
            PlanOp::LetSubquery {
                name,
                plan: subplan,
                correlated,
            } => {
                pipeline.push(format!(
                    "LET {name} = subquery ({}){}",
                    if *correlated {
                        "correlated, per row"
                    } else {
                        "uncorrelated, once"
                    },
                    deferred_note(plan, index)
                ));
                describe_plan(subplan, Some(&scope), depth + 1, sources, pipeline)?;
            }
            PlanOp::Filter(_) => pipeline.push("FILTER".into()),
            PlanOp::Collect(collect) => pipeline.push(collect_desc(collect)),
        }
    }
    if let Some(sort) = &plan.sort {
        let mut desc = format!("SORT ({} keys", sort.keys.len());
        if let Some(locale) = &sort.collation {
            desc.push_str(&format!(", COLLATE {locale}"));
        }
        desc.push(')');
        pipeline.push(desc);
    }
    if let Some(limit) = &plan.limit {
        pipeline.push(format!("LIMIT {}", super::limit::render(limit)));
    }
    // Subquery RETURNs are inner; the outermost RETURN is appended by the
    // caller after the mutation entry.
    if depth > 0 && plan.projection.is_some() {
        pipeline.push(if plan.distinct {
            "RETURN DISTINCT (subquery)".into()
        } else {
            "RETURN (subquery)".into()
        });
    }
    Ok(())
}

fn describe_source(
    scope: &Scope<'_, '_>,
    for_index: usize,
    var: &str,
    source: &PlanSource,
    depth: usize,
) -> Result<Value, ExecutionError> {
    let plan = scope.plan;
    Ok(match source {
        PlanSource::CollectionScan { collection } => {
            let mut scan = json!({
                "kind": "collection_scan",
                "collection": collection,
                "var": var,
                "depth": depth,
                "pushdown": pushdown_json(&analyze_scan(plan, for_index, var)),
            });
            // The fields a backend can read it by for the rows before it.
            let join = join_paths(var, scope);
            if !join.is_empty() {
                scan["join"] = join.iter().map(|path| path.join(".")).collect();
            }
            scan
        }
        PlanSource::VarRef(name) => json!({
            "kind": "var_ref",
            "var": var,
            "of": name,
            "depth": depth,
        }),
        PlanSource::Expression(_) => json!({
            "kind": "expression",
            "var": var,
            "depth": depth,
        }),
        PlanSource::VectorSearch {
            collection,
            options,
            ..
        } => {
            let options = search_options::read(VECTOR_SEARCH, var, options).map_err(validation)?;
            let filter: Vec<String> = options.filter.iter().map(ToString::to_string).collect();
            json!({
                "kind": "vector_search",
                "collection": collection,
                "var": var,
                "depth": depth,
                "limit_pushdown": render_limit_pushdown(plan, for_index, var, &options),
                "top_k": render_top_k(plan, for_index, var, &options),
                "threshold_pushdown": vector_threshold(plan, var).map(|v| v.to_string()),
                "model": options.model.as_ref().map(render_option),
                "filter": filter,
            })
        }
        PlanSource::TextSearch {
            collection,
            fields,
            options,
            ..
        } => {
            let options = search_options::read(TEXT_SEARCH, var, options).map_err(validation)?;
            json!({
                "kind": "text_search",
                "collection": collection,
                "var": var,
                "depth": depth,
                "fields": text_fields(fields),
                "limit_pushdown": render_limit_pushdown(plan, for_index, var, &options),
                "top_k": render_top_k(plan, for_index, var, &options),
            })
        }
        PlanSource::Traversal {
            edge_var,
            path_var,
            min_depth,
            max_depth,
            edges,
            ends,
            options,
        } => {
            // Only the variables the query actually named: the parser invents
            // the others, and showing invented names in a plan is noise.
            let vars: Vec<&str> = [var, edge_var.as_str(), path_var.as_str()]
                .into_iter()
                .filter(|name| !is_synthetic_var(name))
                .collect();
            let shown = traversal_options::describe(options, ends.target.is_some());
            let edges = edges.iter().map(|edges| {
                let direction = format!("{:?}", edges.direction).to_uppercase();
                json!({ "collection": edges.collection, "direction": direction })
            });
            json!({
            "kind": "traversal",
            "edges": edges.collect::<Vec<_>>(),
            "vars": vars,
            // The paths to it are searched from both ends.
            "target": ends.target.as_ref().map(render_end),
            "prefer": shown.prefer,
            "k": shown.k,
            // Correlated ends resolve once per distinct pair of values during
            // the run instead of once before it — the single biggest thing to
            // know about what this traversal will cost.
            "correlated": is_correlated(ends),
            "depth_range": format!("{min_depth}..{max_depth}"),
            "depth": depth,
            "min_confidence": shown.min_confidence,
            "unique_vertices": shown.unique_vertices,
            // Only exact depth 1..1 may prune by confidence (deeper
            // pruning removes paths THROUGH weak edges — post-FILTER
            // semantics differ), and none does with a target.
            "min_confidence_pushdown": traversal_min_confidence(plan, source).map(|v| v.to_string()),
            })
        }
    })
}

/// The target as written when it is short: a text, a bind variable or a field.
fn render_end(end: &crate::ast::Expr) -> Value {
    use crate::ast::Expr;
    match end {
        Expr::String(id) => json!(id),
        Expr::BindVar(name) => json!(format!("@{name}")),
        Expr::Identifier(path) => json!(path.join(".")),
        _ => json!("expression"),
    }
}

/// The searched fields: their names, or the bind variable that holds them.
fn text_fields(fields: &crate::ast::Expr) -> Value {
    use crate::ast::Expr;
    match fields {
        Expr::BindVar(name) => json!(format!("@{name}")),
        Expr::Array(names) => names
            .iter()
            .filter_map(|name| match name {
                Expr::String(name) => Some(json!(name)),
                _ => None,
            })
            .collect(),
        _ => Value::Null,
    }
}

fn pushdown_json(pushdown: &ScanPushdown) -> Value {
    json!({
        "projection": pushdown.fields,
        "predicates": pushdown
            .predicates
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        "all_filters_pushed": pushdown.all_filters_pushed,
        "fetch_limit": pushdown.fetch_limit.as_ref().map(super::limit::render_pushdown),
    })
}

/// Stage labels in exactly the order the runner records statistics — body ops
/// (subquery plans expanded inline after their LET entry), then
/// SORT/LIMIT/RETURN per plan level.
fn stage_labels(plan: &LogicalPlan, depth: usize, out: &mut Vec<(usize, String)>) {
    for op in &plan.body {
        match op {
            PlanOp::For { var, .. } => out.push((depth, format!("FOR {var}"))),
            PlanOp::Let(let_clause) => out.push((depth, format!("LET {}", let_clause.name))),
            PlanOp::LetSubquery {
                name,
                plan: subplan,
                correlated,
            } => {
                out.push((
                    depth,
                    format!(
                        "LET {name} = subquery ({})",
                        if *correlated {
                            "correlated, per row"
                        } else {
                            "uncorrelated, once"
                        }
                    ),
                ));
                stage_labels(subplan, depth + 1, out);
            }
            PlanOp::Filter(_) => out.push((depth, "FILTER".into())),
            PlanOp::Collect(_) => out.push((depth, "COLLECT".into())),
        }
    }
    if plan.sort.is_some() {
        out.push((depth, "SORT".into()));
    }
    if let Some(limit) = &plan.limit {
        out.push((depth, format!("LIMIT {}", super::limit::render(limit))));
    }
    if plan.projection.is_some() {
        out.push((
            depth,
            if plan.distinct {
                "RETURN DISTINCT".into()
            } else {
                "RETURN".into()
            },
        ));
    }
}

/// Sources in site pre-order, mirroring materialization's numbering.
fn source_descriptions(
    plan: &LogicalPlan,
    outer: Option<&Scope<'_, '_>>,
    depth: usize,
    out: &mut Vec<Value>,
) -> Result<(), ExecutionError> {
    let first_site = out.len();
    for (index, op) in plan.body.iter().enumerate() {
        let scope = Scope::at(plan, index, first_site, outer);
        match op {
            PlanOp::For { var, source } => {
                out.push(describe_source(&scope, index, var, source, depth)?);
            }
            PlanOp::LetSubquery { plan: subplan, .. } => {
                source_descriptions(subplan, Some(&scope), depth + 1, out)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// The EXPLAIN ANALYZE report: static plan description merged with the
/// measured statistics. Logical stage counts exclude speculative read rounds;
/// attempted stage counts and source work retain them. Backend fetch work and
/// every `*_ms` field may differ from the in-memory engine.
pub(super) fn analyze_report(
    plan: &LogicalPlan,
    state: &AnalyzeState,
    total_ms: f64,
    source_rows: u64,
    result_rows: usize,
) -> Result<Vec<Value>, ExecutionError> {
    let mut sources = Vec::new();
    source_descriptions(plan, None, 0, &mut sources)?;
    for (site, source) in sources.iter_mut().enumerate() {
        if let (Some(stat), Some(obj)) = (state.sites.get(&site), source.as_object_mut()) {
            obj.insert("rows".into(), json!(stat.rows));
            obj.insert("fetch_ms".into(), json!(round_ms(stat.fetch_ms)));
            obj.insert("fetches".into(), json!(stat.fetches));
        }
    }
    let mut labels = Vec::new();
    stage_labels(plan, 0, &mut labels);
    let stages: Vec<Value> = labels
        .iter()
        .zip(&state.stages)
        .map(|((depth, label), stat)| {
            json!({
                "stage": label,
                "depth": depth,
                "rows": stat.rows,
                "runs": stat.runs,
                "attempted_rows": stat.attempted_rows,
                "attempted_runs": stat.attempted_runs,
            })
        })
        .collect();
    Ok(vec![json!({
        "analyze": true,
        "sources": sources,
        "stages": stages,
        "stats": {
            "total_ms": round_ms(total_ms),
            "source_rows": source_rows,
            "result_rows": result_rows,
            "document_fetches": state.document_fetches,
            "document_fetch_ms": round_ms(state.document_fetch_ms),
        },
        "bind_vars": plan.bind_vars,
    })])
}

fn round_ms(ms: f64) -> f64 {
    (ms * 1000.0).round() / 1000.0
}

fn collect_desc(collect: &CollectClause) -> String {
    let mut desc = format!("COLLECT ({} keys", collect.bindings.len());
    if !collect.aggregates.is_empty() {
        desc.push_str(&format!(", {} aggregates", collect.aggregates.len()));
    }
    if collect.into.is_some() {
        desc.push_str(", INTO");
    }
    if collect.count_into.is_some() {
        desc.push_str(", WITH COUNT");
    }
    desc.push(')');
    desc
}

fn mutation_desc(mutation: &MutationClause) -> String {
    match mutation {
        MutationClause::Insert { collection, .. } => format!("INSERT INTO {collection}"),
        MutationClause::Update { collection, .. } => format!("UPDATE IN {collection}"),
        MutationClause::Replace { collection, .. } => format!("REPLACE IN {collection}"),
        MutationClause::Remove { collection, .. } => format!("REMOVE IN {collection}"),
        MutationClause::Upsert { collection, .. } => format!("UPSERT IN {collection}"),
    }
}
