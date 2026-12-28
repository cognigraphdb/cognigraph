use std::cmp::Ordering;

use serde_json::{Value, json};

use crate::ast::{CollectClause, SortClause, SortDirection};
use crate::functions::{Distinct, Kept, Running, write_canonical};
use crate::planner::LogicalPlan;

use super::eval::eval_expr;
use super::materialize::is_synthetic_var;
use super::memory::{MemoryMeter, weight};
use super::run::RunCx;
use super::{Deadline, Env, ExecutionError};

/// What one running aggregate is charged: a number and its state.
pub(super) const RUNNING_BYTES: u64 = 48;

/// What one of the different values an aggregate has met is charged besides
/// its key: a slot of the set and an allocation.
const KEY_BYTES: u64 = 64;

/// What a number an aggregate keeps is charged: twice its size, for a list
/// that doubles when it is full.
const NUMBER_BYTES: u64 = 32;

/// One aggregate of one group, and what has been counted for the values it
/// keeps beyond [`RUNNING_BYTES`]. `MIN` and `MAX` keep a copy of an input,
/// which may be a long string: the largest one the group has held is counted,
/// so replacing it does not count it again. `COUNT_DISTINCT` and `UNIQUE`
/// keep a key for each different value, `MEDIAN` and `PERCENTILE` every
/// number, until the groups are made.
#[derive(Clone)]
struct Aggregate {
    running: Option<Running>,
    value: u64,
    until_made: u64,
}

impl Aggregate {
    fn new(function: &str, rest: &[Value]) -> Self {
        Self {
            running: Running::new(function, rest),
            value: 0,
            until_made: 0,
        }
    }

    fn push(&mut self, value: &Value, memory: &MemoryMeter) -> Result<(), ExecutionError> {
        let Some(running) = &mut self.running else {
            return Ok(());
        };
        let kept = running.push(value);
        if !memory.enabled() {
            return Ok(());
        }
        match kept {
            Kept::Nothing => Ok(()),
            Kept::Number => {
                self.until_made += NUMBER_BYTES;
                memory.retain(NUMBER_BYTES)
            }
            Kept::Instead => {
                let held = weight(value) - weight(&Value::Null);
                let more = held.saturating_sub(self.value);
                self.value += more;
                memory.retain(more)
            }
            Kept::Besides { key, copy } => {
                let key = KEY_BYTES + key as u64;
                self.until_made += key;
                memory.retain(key + if copy { weight(value) } else { 0 })
            }
        }
    }

    /// The array built-ins are the same accumulators, so a group's value
    /// equals the function over its values.
    fn finish(self, memory: &MemoryMeter) -> Value {
        memory.release(self.until_made);
        self.running.map_or(Value::Null, Running::finish)
    }
}

/// COLLECT: the groups of `rows`, each a row of the names it makes.
pub(super) fn collect_rows(
    collect: &CollectClause,
    rows: &[Env],
    cx: &RunCx<'_>,
) -> Result<Vec<Env>, ExecutionError> {
    let eval_ctx = cx.eval();
    // Keys, row count, one running value per aggregate, captured values.
    type Group = (Vec<Value>, usize, Vec<Aggregate>, Vec<Value>);
    let mut groups: Vec<Group> = Vec::new();
    // Hash grouping over a canonical key encoding that mirrors
    // `values_equal` exactly (numbers by value, objects key-order
    // insensitive) — first-seen group order and first-seen key VALUES
    // (e.g. int 2 before float 2.0) are preserved.
    let mut group_index: std::collections::HashMap<Vec<u8>, usize> =
        std::collections::HashMap::new();
    let mut canonical = Vec::new();
    // The arguments that are not of a row are the same for every group.
    let unfed = collect
        .aggregates
        .iter()
        .map(|agg| {
            let rest = agg.rest.iter();
            let rest = rest.map(|expr| eval_expr(expr, &Env::new(), &eval_ctx));
            Ok(Aggregate::new(
                &agg.function,
                &rest.collect::<Result<Vec<_>, _>>()?,
            ))
        })
        .collect::<Result<Vec<_>, ExecutionError>>()?;
    let empty_group = |keys: Vec<Value>| -> Group { (keys, 0, unfed.clone(), Vec::new()) };
    // COLLECT reads every row: charged and timed like the stages before it.
    cx.charge_rows(rows.len() as u64)?;
    let metered = cx.memory.enabled();
    for env in rows {
        cx.deadline.check()?;
        let keys = collect
            .bindings
            .iter()
            .map(|binding| eval_expr(&binding.expr, env, &eval_ctx))
            .collect::<Result<Vec<_>, _>>()?;
        let agg_values = collect
            .aggregates
            .iter()
            .map(|agg| eval_expr(&agg.expr, env, &eval_ctx))
            .collect::<Result<Vec<_>, _>>()?;
        let captured = match &collect.into {
            Some(into) => Some(match &into.projection {
                Some(projection) => eval_expr(projection, env, &eval_ctx)?,
                // Bare INTO captures the in-scope variables a query can
                // name, sorted for deterministic output. The names the
                // parser invented (an inline subquery's result, an
                // unnamed edge or path) are left out.
                None => Value::Object(
                    env.iter()
                        .filter(|(name, _)| !is_synthetic_var(name))
                        .collect::<std::collections::BTreeMap<_, _>>()
                        .into_iter()
                        .map(|(k, v)| (k.clone(), Value::clone(v)))
                        .collect(),
                ),
            }),
            None => None,
        };
        canonical.clear();
        for key in &keys {
            write_canonical(key, &mut canonical);
        }
        let known = group_index.get(&canonical).copied();
        if metered {
            // A group keeps its first keys, one running value per
            // aggregate and every captured value.
            let mut kept = captured.as_ref().map_or(0, weight);
            if known.is_none() {
                kept += keys.iter().map(weight).sum::<u64>()
                    + RUNNING_BYTES * collect.aggregates.len() as u64;
            }
            cx.memory.retain(kept)?;
        }
        let at = match known {
            Some(at) => at,
            None => {
                group_index.insert(canonical.clone(), groups.len());
                groups.push(empty_group(keys));
                groups.len() - 1
            }
        };
        let (_, count, aggregates, captures) = &mut groups[at];
        *count += 1;
        for (aggregate, value) in aggregates.iter_mut().zip(&agg_values) {
            aggregate.push(value, &cx.memory)?;
        }
        captures.extend(captured);
    }
    // Without a key every row is in one group, which is there even when
    // no row is: its count is 0 and its aggregates are over nothing.
    if groups.is_empty() && collect.bindings.is_empty() {
        cx.memory
            .retain(RUNNING_BYTES * collect.aggregates.len() as u64)?;
        groups.push(empty_group(Vec::new()));
    }
    let rows = groups
        .into_iter()
        .map(|(keys, count, aggregates, captures)| {
            let mut env = Env::new();
            for (binding, key) in collect.bindings.iter().zip(keys) {
                env.insert(binding.name.clone(), key.into());
            }
            for (agg, aggregate) in collect.aggregates.iter().zip(aggregates) {
                env.insert(agg.name.clone(), aggregate.finish(&cx.memory).into());
            }
            if let Some(into) = &collect.into {
                env.insert(into.name.clone(), Value::Array(captures).into());
            }
            if let Some(count_var) = &collect.count_into {
                env.insert(count_var.clone(), json!(count).into());
            }
            env
        })
        .collect();
    Ok(rows)
}

/// SORT and LIMIT, which with the body decide WHICH rows survive. The
/// projection is separate so the runner can execute deferred LETs
/// (move-calculations-down) between the two.
pub(super) fn apply_sort_limit(
    plan: &LogicalPlan,
    rows: &mut Vec<Env>,
    cx: &RunCx<'_>,
    stage: &mut usize,
) -> Result<(), ExecutionError> {
    if let Some(sort) = &plan.sort {
        // The rows LIMIT keeps; an unresolvable limit is reported below,
        // after the sort, as before.
        let keep = plan.limit.as_ref().and_then(|limit| {
            super::limit::resolve_limit(limit, cx.bind_vars, plan.max_limit)
                .ok()
                .map(super::limit::ResolvedLimit::fetch_len)
        });
        sort_rows(rows, sort, keep, cx)?;
        cx.record_stage(*stage, rows.len());
        *stage += 1;
    }

    if let Some(limit) = &plan.limit {
        let resolved = super::limit::resolve_limit(limit, cx.bind_vars, plan.max_limit)?;
        *rows = apply_limit(std::mem::take(rows), resolved);
        cx.record_stage(*stage, rows.len());
        *stage += 1;
    }
    Ok(())
}

/// `RETURN DISTINCT`: drop each value equal to an earlier one. The same
/// canonical-key dedup as COLLECT, so equality is CGQL's (`2` and `2.0` are
/// one value) and the first occurrence wins, both in order and in value
/// shape (int 2 survives over a later 2.0). `check` runs before each value.
pub(super) fn distinct_values(
    values: Vec<Value>,
    mut check: impl FnMut() -> Result<(), ExecutionError>,
) -> Result<Vec<Value>, ExecutionError> {
    let mut met = Distinct::default();
    let mut unique: Vec<Value> = Vec::new();
    for value in values {
        check()?;
        if met.add(&value).is_some() {
            unique.push(value);
        }
    }
    Ok(unique)
}

/// RETURN (and DISTINCT), over rows that already survived the tail.
pub(super) fn apply_projection(
    plan: &LogicalPlan,
    rows: &mut Vec<Env>,
    cx: &RunCx<'_>,
    stage: &mut usize,
) -> Result<Vec<Value>, ExecutionError> {
    let eval_ctx = cx.eval();
    let deadline = &cx.deadline;
    let projection = plan
        .projection
        .as_ref()
        .ok_or_else(|| ExecutionError::Backend("read query missing RETURN".into()))?;
    let projected = std::mem::take(rows)
        .into_iter()
        .map(|env| {
            deadline.check()?;
            let value = eval_expr(projection, &env, &eval_ctx)?;
            cx.memory.retain_value(&value)?;
            Ok(value)
        })
        .collect::<Result<Vec<_>, ExecutionError>>()?;

    if plan.distinct {
        let mut ticks = 0u32;
        let unique = distinct_values(projected, || deadline.check_every(&mut ticks))?;
        cx.record_stage(*stage, unique.len());
        *stage += 1;
        return Ok(unique);
    }
    cx.record_stage(*stage, projected.len());
    *stage += 1;
    Ok(projected)
}

/// Order `rows` by `sort`. With `keep`, only the first `keep` rows of that
/// order are needed: they are selected and only they are sorted.
fn sort_rows(
    rows: &mut Vec<Env>,
    sort: &SortClause,
    keep: Option<usize>,
    cx: &RunCx<'_>,
) -> Result<(), ExecutionError> {
    let eval_ctx = cx.eval();
    let ctx = &eval_ctx;
    // SORT reads every row: charged and timed like the stages before it.
    cx.charge_rows(rows.len() as u64)?;
    let mut key_bytes = 0u64;
    let collator = match &sort.collation {
        Some(locale) => {
            let locale: icu::locale::Locale = locale
                .parse()
                .map_err(|_| ExecutionError::InvalidInput(format!("invalid locale `{locale}`")))?;
            Some(
                icu::collator::Collator::try_new(
                    icu::collator::CollatorPreferences::from(&locale),
                    icu::collator::options::CollatorOptions::default(),
                )
                .map_err(|e| ExecutionError::Backend(format!("collator: {e}")))?,
            )
        }
        None => None,
    };
    // Schwartzian by move: rows travel with their keys, so ordering costs
    // zero row clones (the old permute-by-index cloned every row).
    let keyed = std::mem::take(rows)
        .into_iter()
        .map(|env| {
            cx.deadline.check()?;
            let values = sort
                .keys
                .iter()
                .map(|key| eval_expr(&key.expr, &env, ctx))
                .collect::<Result<Vec<_>, _>>()?;
            if cx.memory.enabled() {
                let bytes = values.iter().map(weight).sum::<u64>();
                cx.memory.retain(bytes)?;
                key_bytes = key_bytes.saturating_add(bytes);
            }
            Ok((values, env))
        })
        .collect::<Result<Vec<_>, ExecutionError>>()?;
    let compare = |(left, _): &(Vec<Value>, Env), (right, _): &(Vec<Value>, Env)| {
        for (position, key) in sort.keys.iter().enumerate() {
            let ord = compare_sort_key(
                &left[position],
                &right[position],
                key.direction,
                collator.as_ref(),
            );
            if ord != Ordering::Equal {
                return ord;
            }
        }
        Ordering::Equal
    };
    let keyed = match keep {
        Some(keep) if keep < keyed.len() => first_sorted(keyed, keep, &cx.deadline, compare)?,
        _ => sort_within_deadline(keyed, &cx.deadline, compare)?,
    };
    *rows = keyed.into_iter().map(|(_, env)| env).collect();
    // The keys are dropped with the sort.
    cx.memory.release(key_bytes);
    Ok(())
}

/// The first `keep` items in stable `compare` order, sorted: the input
/// position breaks ties, so selecting them and sorting only them matches
/// the stable sort of everything.
fn first_sorted<T>(
    items: Vec<T>,
    keep: usize,
    deadline: &Deadline,
    compare: impl Fn(&T, &T) -> Ordering,
) -> Result<Vec<T>, ExecutionError> {
    if keep == 0 {
        return Ok(Vec::new());
    }
    let order = |(left_at, left): &(usize, T), (right_at, right): &(usize, T)| {
        compare(left, right).then(left_at.cmp(right_at))
    };
    let mut indexed: Vec<(usize, T)> = items.into_iter().enumerate().collect();
    indexed.select_nth_unstable_by(keep - 1, order);
    indexed.truncate(keep);
    deadline.check()?;
    let sorted = sort_within_deadline(indexed, deadline, order)?;
    Ok(sorted.into_iter().map(|(_, item)| item).collect())
}

/// Rows per sorted run when a deadline applies.
const SORT_RUN: usize = 1 << 14;

/// A stable sort that can stop. Without a deadline, or for a short input, it
/// is the standard sort. Otherwise it sorts fixed-size runs and merges them
/// pairwise, reading the clock between runs and once every 1,024 merged
/// rows, so a large `SORT` ends with the query's time budget instead of
/// outliving it.
pub(super) fn sort_within_deadline<T>(
    mut items: Vec<T>,
    deadline: &Deadline,
    compare: impl Fn(&T, &T) -> Ordering,
) -> Result<Vec<T>, ExecutionError> {
    if !deadline.can_stop() || items.len() <= SORT_RUN {
        items.sort_by(&compare);
        return Ok(items);
    }
    let mut runs: Vec<Vec<T>> = Vec::with_capacity(items.len().div_ceil(SORT_RUN));
    let mut source = items.into_iter();
    loop {
        let mut run: Vec<T> = source.by_ref().take(SORT_RUN).collect();
        if run.is_empty() {
            break;
        }
        deadline.check()?;
        run.sort_by(&compare);
        runs.push(run);
    }
    while runs.len() > 1 {
        let mut merged = Vec::with_capacity(runs.len().div_ceil(2));
        let mut pending = runs.into_iter();
        while let Some(left) = pending.next() {
            match pending.next() {
                Some(right) => merged.push(merge_runs(left, right, deadline, &compare)?),
                None => merged.push(left),
            }
        }
        runs = merged;
    }
    Ok(runs.pop().unwrap_or_default())
}

/// Merge two sorted runs, taking from the left on ties to stay stable.
fn merge_runs<T>(
    left: Vec<T>,
    right: Vec<T>,
    deadline: &Deadline,
    compare: &impl Fn(&T, &T) -> Ordering,
) -> Result<Vec<T>, ExecutionError> {
    let mut out = Vec::with_capacity(left.len() + right.len());
    let mut left = left.into_iter().peekable();
    let mut right = right.into_iter().peekable();
    let mut ticks = 0u32;
    loop {
        deadline.check_every(&mut ticks)?;
        let take_right = match (left.peek(), right.peek()) {
            (Some(a), Some(b)) => compare(b, a) == Ordering::Less,
            (Some(_), None) => {
                out.extend(left);
                break;
            }
            (None, _) => {
                out.extend(right);
                break;
            }
        };
        out.extend(if take_right {
            right.next()
        } else {
            left.next()
        });
    }
    Ok(out)
}

fn compare_sort_key(
    left: &Value,
    right: &Value,
    direction: SortDirection,
    collator: Option<&icu::collator::CollatorBorrowed<'_>>,
) -> Ordering {
    let ord = match (left, right) {
        (Value::Number(left), Value::Number(right)) => cognigraph_core::number_cmp(left, right),
        (Value::String(left), Value::String(right)) => match collator {
            Some(collator) => collator.compare(left, right),
            None => left.cmp(right),
        },
        (Value::Bool(left), Value::Bool(right)) => left.cmp(right),
        // Everything else takes the total order `SORTED` uses: nulls compare
        // equal (the stable sort keeps their input order), arrays element-wise
        // then by length, objects by key list then values, and different
        // kinds on the ladder null < bool < number < string < array < object.
        // Comparing different kinds as equal is not an order (1 = null = 2 but
        // 1 < 2), and the standard sort panics on such a comparison.
        _ => crate::functions::total_order(left, right),
    };
    match direction {
        SortDirection::Asc => ord,
        SortDirection::Desc => ord.reverse(),
    }
}

fn apply_limit(rows: Vec<Env>, limit: super::limit::ResolvedLimit) -> Vec<Env> {
    rows.into_iter()
        .skip(limit.offset_len())
        .take(limit.count_len())
        .collect()
}

#[cfg(test)]
#[path = "pipeline_sort_tests.rs"]
mod sort_tests;
