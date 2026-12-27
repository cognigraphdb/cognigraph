//! Going through the rows that have been read for the values of a join: see
//! `join_values.rs`.

use std::collections::{HashMap, HashSet};

use cognigraph_core::{
    FieldPredicate, GraphBackend, PredicateOp, ValueRange, ValueRanges, lookup_allowance,
};
use serde_json::Value;

use crate::ast::{Expr, LetClause};
use crate::functions::write_canonical;

use super::eval::eval_expr;
use super::join_cost::Cost;
use super::join_values::{Asks, Elements, JoinKey, Step};
use super::run::{Materialized, RunCx, SiteRows};
use super::{Binding, Env, ExecutionError, backend_execution_error};

/// The predicates `keys` make for the rows that have been read. A key whose
/// values are too many, or fail to evaluate, makes none.
pub(super) async fn narrow(
    collection: &str,
    keys: &[JoinKey<'_>],
    backend: &dyn GraphBackend,
    cx: &RunCx<'_>,
    sites: &mut Materialized,
    standing: &mut [Env],
) -> Result<Vec<FieldPredicate>, ExecutionError> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let documents = backend
        .document_count(collection)
        .await
        .map_err(backend_execution_error)?;
    let Some(documents) = documents else {
        return Ok(Vec::new());
    };
    let mut predicates = Vec::new();
    for key in keys {
        let Some(found) = key.found(documents, cx, sites, standing)? else {
            continue;
        };
        let (op, value) = match found {
            Found::Values(mut values) if values.len() == 1 => (PredicateOp::Eq, values.remove(0)),
            Found::Values(values) => (PredicateOp::In, Value::Array(values)),
            Found::Ranges(ranges) => (PredicateOp::Within, ranges.to_value()),
        };
        predicates.push(FieldPredicate {
            path: key.path.clone(),
            op,
            value,
        });
    }
    Ok(predicates)
}

/// What the rows ask for.
enum Found {
    /// The distinct values, each once.
    Values(Vec<Value>),
    /// The ranges, those that meet joined.
    Ranges(ValueRanges),
}

/// Why a walk ended before the last row.
enum Halt {
    /// The values are not worth having, or not to be had.
    Unknown,
    Failed(ExecutionError),
}

impl From<ExecutionError> for Halt {
    fn from(error: ExecutionError) -> Self {
        Self::Failed(error)
    }
}

/// A [`Step`] with the rows it goes through.
enum Stage<'r> {
    Docs(&'r str, &'r mut [Value]),
    Envs(&'r [String], &'r mut [Env]),
    Each(&'r str, &'r Elements<'r>, Cost<'r>),
    Let(&'r LetClause, Cost<'r>),
    Keep(&'r [&'r Expr], Cost<'r>),
}

impl JoinKey<'_> {
    /// The values, or the ranges: at most as many as the store would look up
    /// in a collection of `documents`, found with no more work than reading
    /// that collection is.
    fn found(
        &self,
        documents: usize,
        cx: &RunCx<'_>,
        sites: &mut Materialized,
        standing: &mut [Env],
    ) -> Result<Option<Found>, ExecutionError> {
        let mut read: HashMap<usize, &mut SiteRows> =
            sites.iter_mut().map(|(site, rows)| (*site, rows)).collect();
        let mut standing = Some(standing);
        let mut env = Env::new();
        let mut stages = Vec::with_capacity(self.steps.len());
        for step in &self.steps {
            let mut slot = |name: &str| env.insert(name.to_string(), Value::Null.into());
            stages.push(match step {
                Step::Read { site, names } => {
                    names.iter().for_each(|name| {
                        slot(name);
                    });
                    match (read.remove(site), names.as_slice()) {
                        (Some(SiteRows::Docs(docs)), [var]) => Stage::Docs(var, docs),
                        (Some(SiteRows::Envs(envs)), names) => Stage::Envs(names, envs),
                        _ => return Ok(None),
                    }
                }
                Step::Standing { names } => {
                    names.iter().for_each(|name| {
                        slot(name);
                    });
                    Stage::Envs(names, standing.take().unwrap_or_default())
                }
                Step::Each { var, list } => {
                    slot(var);
                    let read = match list {
                        Elements::Of(_) => None,
                        Elements::In(list) => Some(*list),
                    };
                    Stage::Each(var, list, Cost::of(read, cx.bind_vars))
                }
                Step::Let(clause) => {
                    slot(&clause.name);
                    Stage::Let(clause, Cost::of([&clause.expr], cx.bind_vars))
                }
                Step::Keep(conditions) => {
                    let cost = Cost::of(conditions.iter().copied(), cx.bind_vars);
                    Stage::Keep(conditions, cost)
                }
            });
        }
        let most = lookup_allowance(documents);
        let mut walk = Walk {
            key: self,
            cost: Cost::of(self.asks.exprs(), cx.bind_vars),
            cx,
            most,
            left: documents.max(most),
            ticks: 0,
            seen: HashSet::new(),
            values: Vec::new(),
            ranges: Vec::new(),
        };
        match walk.through(&mut stages, &mut env) {
            Ok(()) if matches!(self.asks, Asks::Within(_)) => {
                let ranges = ValueRanges::new(walk.ranges);
                Ok((ranges.as_slice().len() <= most).then_some(Found::Ranges(ranges)))
            }
            Ok(()) => Ok(Some(Found::Values(walk.values))),
            Err(Halt::Unknown) => Ok(None),
            Err(Halt::Failed(error)) => Err(error),
        }
    }
}

struct Walk<'w> {
    key: &'w JoinKey<'w>,
    cost: Cost<'w>,
    cx: &'w RunCx<'w>,
    /// How many distinct values are still worth having.
    most: usize,
    /// How much may still be read: the work of going through one row, and
    /// more for a long value.
    left: usize,
    ticks: u32,
    /// The values found, in the encoding under which equal ones are the same.
    seen: HashSet<Vec<u8>>,
    values: Vec<Value>,
    /// The ranges found, one for a row at most. Many may turn out to be one,
    /// so they are counted at the end.
    ranges: Vec<ValueRange>,
}

/// Put `value` where `env` holds `name`, and what was there in its place.
/// Rows are lent to the environment this way instead of copied into it.
fn swap(env: &mut Env, name: &str, value: &mut Binding) -> Result<(), Halt> {
    std::mem::swap(env.get_mut(name).ok_or(Halt::Unknown)?, value);
    Ok(())
}

impl Walk<'_> {
    fn through(&mut self, stages: &mut [Stage<'_>], env: &mut Env) -> Result<(), Halt> {
        let Some((stage, rest)) = stages.split_first_mut() else {
            return self.reached(env);
        };
        match stage {
            Stage::Docs(var, docs) => {
                for doc in docs.iter_mut() {
                    self.step()?;
                    let mut lent = Binding::Owned(std::mem::take(doc));
                    swap(env, var, &mut lent)?;
                    let walked = self.through(rest, env);
                    swap(env, var, &mut lent)?;
                    if let Binding::Owned(back) = lent {
                        *doc = back;
                    }
                    walked?;
                }
                Ok(())
            }
            Stage::Envs(names, rows) => {
                for row in rows.iter_mut() {
                    self.step()?;
                    if !names.iter().all(|name| row.contains_key(name)) {
                        return Err(Halt::Unknown);
                    }
                    let mut exchange = |env: &mut Env| {
                        names.iter().try_for_each(|name| {
                            let lent = row.get_mut(name).ok_or(Halt::Unknown)?;
                            swap(env, name, lent)
                        })
                    };
                    exchange(env)?;
                    let walked = self.through(rest, env);
                    exchange(env)?;
                    walked?;
                }
                Ok(())
            }
            Stage::Each(var, list, cost) => {
                self.spend(cost.for_row(env))?;
                let list = match list {
                    Elements::Of(name) => env.get(*name).map(|list| Value::clone(list)),
                    Elements::In(expr) => eval_expr(expr, env, &self.cx.eval()).ok(),
                };
                match list {
                    Some(Value::Array(items)) => {
                        for item in items {
                            self.step()?;
                            swap(env, var, &mut item.into())?;
                            self.through(rest, env)?;
                        }
                        Ok(())
                    }
                    Some(Value::Null) => Ok(()),
                    // The query fails on it, if it gets there.
                    _ => Err(Halt::Unknown),
                }
            }
            Stage::Let(clause, cost) => {
                self.spend(cost.for_row(env))?;
                let value =
                    eval_expr(&clause.expr, env, &self.cx.eval()).map_err(|_| Halt::Unknown)?;
                swap(env, &clause.name, &mut value.into())?;
                self.through(rest, env)
            }
            Stage::Keep(conditions, cost) => {
                self.spend(cost.for_row(env))?;
                let dropped = conditions.iter().any(|condition| {
                    matches!(
                        eval_expr(condition, env, &self.cx.eval()),
                        Ok(Value::Bool(false) | Value::Null)
                    )
                });
                if dropped {
                    return Ok(());
                }
                self.through(rest, env)
            }
        }
    }

    fn step(&mut self) -> Result<(), Halt> {
        self.spend(1)?;
        Ok(self.cx.deadline.check_every(&mut self.ticks)?)
    }

    fn spend(&mut self, work: usize) -> Result<(), Halt> {
        self.left = self.left.checked_sub(work).ok_or(Halt::Unknown)?;
        Ok(())
    }

    /// One row that reaches the scan.
    fn reached(&mut self, env: &Env) -> Result<(), Halt> {
        self.spend(self.cost.for_row(env))?;
        let value = |expr| eval_expr(expr, env, &self.cx.eval()).map_err(|_| Halt::Unknown);
        match &self.key.asks {
            Asks::Value(expr) => self.add(value(expr)?),
            Asks::Listed(expr) => {
                // Nothing is in what is not a list.
                let Value::Array(items) = value(expr)? else {
                    return Ok(());
                };
                for item in items {
                    self.step()?;
                    self.add(item)?;
                }
                Ok(())
            }
            Asks::Within(bounds) => {
                let bounds = bounds.iter().map(|(op, bound)| Ok((*op, value(bound)?)));
                let bounds = bounds.collect::<Result<Vec<_>, Halt>>()?;
                for (_, bound) in &bounds {
                    let retained = self.cx.memory.retain_value(bound);
                    retained.map_err(|_| Halt::Unknown)?;
                }
                // Without a range the row wants no document.
                self.ranges.extend(ValueRange::of(bounds));
                Ok(())
            }
        }
    }

    fn add(&mut self, value: Value) -> Result<(), Halt> {
        if matches!(value, Value::Array(_) | Value::Object(_)) {
            return Err(Halt::Unknown);
        }
        let mut encoded = Vec::new();
        write_canonical(&value, &mut encoded);
        if !self.seen.insert(encoded) {
            return Ok(());
        }
        self.most = self.most.checked_sub(1).ok_or(Halt::Unknown)?;
        self.cx
            .memory
            .retain_value(&value)
            .map_err(|_| Halt::Unknown)?;
        self.values.push(value);
        Ok(())
    }
}
