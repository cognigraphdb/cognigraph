//! Which documents of a joined collection a row is paired with.
//!
//! Without a condition that ties them, a `FOR` binds every document to every
//! row. With one, the documents of the site are looked up for each row: by a
//! hash of a field when it has to equal a value of the row, by the order of a
//! field when it has to lie within bounds of the row. Either way the `FILTER`
//! the condition is of still runs, so a lookup narrows the pairs and never
//! decides one.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;

use cognigraph_core::{ValueRange, value_order};
use serde_json::Value;

use crate::ast::Expr;
use crate::planner::{LogicalPlan, expr_reads_into};

use super::eval::eval_expr;
use super::join_conditions::{BoundedFields, bounded, equal_to, filters, is_two_sided};
use super::join_index::{JoinIndex, value_at};
use super::run::{RunCx, bound_in, mentions_var};
use super::{Deadline, Env, ExecutionError};

/// How often the documents are gone through for a row before they are put in
/// the order of the field, which takes about as long as that.
const PASSES: usize = 6;

/// The conditions the documents of a site are looked up by.
///
/// The expressions are the plan's own, not copies: see
/// [`super::eval::ListCache`].
pub(super) enum JoinHint<'p> {
    /// `var.path == value`.
    Equal(Vec<String>, &'p Expr),
    /// Bounds of one field or more.
    Within(BoundedFields<'p>),
}

impl<'p> JoinHint<'p> {
    /// The conditions on `var` among this plan's filters whose values the
    /// rows reaching its `FOR` give (`row` is one of them; they all bind the
    /// same names). One over a variable bound by a later `FOR` is not a hint
    /// here. A value from the row tells more than a constant, by which the
    /// store has chosen the documents already, and an equal value more than
    /// bounds.
    pub fn of(plan: &'p LogicalPlan, var: &str, row: &Env) -> Option<Self> {
        let conditions = || filters(plan.row_ops().iter());
        let known = |value: &Expr| !mentions_var(value, var) && bound_in(value, row);
        let (mut fixed, mut constant) = (None, None);
        for (path, value) in conditions().filter_map(|c| equal_to(c, var, &known)) {
            let mut names = BTreeSet::new();
            expr_reads_into(value, &mut names);
            let hint = if names.is_empty() {
                &mut constant
            } else {
                &mut fixed
            };
            hint.get_or_insert(Self::Equal(path, value));
        }
        let within = || {
            let mut fields = bounded(conditions(), var, known);
            // The field with bounds on both sides leaves the fewest documents.
            fields.sort_by_key(|(_, bounds)| !is_two_sided(bounds));
            (!fields.is_empty()).then_some(Self::Within(fields))
        };
        fixed.or_else(within).or(constant)
    }

    /// Whether `index` is one this can be looked up in.
    pub fn is_on(&self, index: &SiteIndex) -> bool {
        match (self, index) {
            (Self::Equal(path, _), SiteIndex::Equal(index)) => index.is_on(path),
            (Self::Within(fields), SiteIndex::Order(order)) => order.path == fields[0].0,
            _ => false,
        }
    }

    pub fn index(
        &self,
        docs: &[Arc<Value>],
        deadline: &Deadline,
    ) -> Result<SiteIndex, ExecutionError> {
        Ok(match self {
            Self::Equal(path, _) => SiteIndex::Equal(JoinIndex::build(docs, path, deadline)?),
            Self::Within(fields) => SiteIndex::Order(FieldOrder {
                path: fields[0].0.clone(),
                asked: 0,
                by_value: None,
            }),
        })
    }
}

/// What the documents of a site are looked up in.
#[derive(Clone)]
pub(super) enum SiteIndex {
    Equal(JoinIndex),
    Order(FieldOrder),
}

/// The documents by the value of one field, once that pays.
#[derive(Clone)]
pub(super) struct FieldOrder {
    path: Vec<String>,
    /// How many rows the documents were gone through for.
    asked: usize,
    /// Positions of those with a text or a number, the only values in an
    /// order with a bound.
    by_value: Option<Vec<usize>>,
}

/// Positions of documents, in their order.
pub(super) enum Found<'i> {
    All,
    These(Cow<'i, [usize]>),
}

impl SiteIndex {
    /// Say how many rows are about to be looked up.
    pub fn prepare(
        &mut self,
        docs: &[Arc<Value>],
        rows: usize,
        deadline: &Deadline,
    ) -> Result<(), ExecutionError> {
        match self {
            Self::Equal(_) => Ok(()),
            Self::Order(order) => order.prepare(docs, rows, deadline),
        }
    }

    /// The documents to pair with the row `env`: every one when a value of
    /// the condition cannot be computed, since a condition before it may keep
    /// the `FILTER` from computing it at all.
    pub fn find<'i>(
        &'i self,
        docs: &[Arc<Value>],
        hint: &JoinHint<'_>,
        env: &Env,
        cx: &RunCx<'_>,
        ticks: &mut u32,
    ) -> Result<Found<'i>, ExecutionError> {
        match (self, hint) {
            (Self::Equal(index), JoinHint::Equal(_, value)) => {
                Ok(match eval_expr(value, env, &cx.eval()) {
                    Ok(value) => Found::These(Cow::Borrowed(index.candidates(&value))),
                    Err(_) => Found::All,
                })
            }
            (Self::Order(order), JoinHint::Within(fields)) => {
                let Some(ranges) = ranges_of(fields, env, cx) else {
                    return Ok(Found::All);
                };
                order.within(docs, &ranges, &cx.deadline, ticks)
            }
            // `JoinHint::is_on` keeps the two together.
            _ => Ok(Found::All),
        }
    }
}

/// A field and what a row leaves of its values, `None` for nothing.
type Left<'f> = (&'f [String], Option<ValueRange>);

/// What `env` leaves of each field, or `None` when a bound cannot be
/// computed. Every bound is, so that all the documents they look up are
/// asked for in one round.
fn ranges_of<'f>(
    fields: &'f BoundedFields<'_>,
    env: &Env,
    cx: &RunCx<'_>,
) -> Option<Vec<Left<'f>>> {
    let left = fields.iter().map(|(path, bounds)| {
        let bounds: Vec<_> = bounds
            .iter()
            .map(|(op, bound)| (*op, eval_expr(bound, env, &cx.eval())))
            .collect();
        let bounds = bounds
            .into_iter()
            .map(|(op, bound)| Some((op, bound.ok()?)));
        let bounds: Vec<_> = bounds.collect::<Option<_>>()?;
        Some((path.as_slice(), ValueRange::of(bounds)))
    });
    let left: Vec<Option<Left<'f>>> = left.collect();
    left.into_iter().collect()
}

impl FieldOrder {
    fn prepare(
        &mut self,
        docs: &[Arc<Value>],
        rows: usize,
        deadline: &Deadline,
    ) -> Result<(), ExecutionError> {
        self.asked = self.asked.saturating_add(rows);
        if self.by_value.is_some() || self.asked <= PASSES {
            return Ok(());
        }
        let mut ticks = 0u32;
        let mut values = Vec::with_capacity(docs.len());
        for (at, doc) in docs.iter().enumerate() {
            deadline.check_every(&mut ticks)?;
            let value = value_at(doc, &self.path);
            if value.is_string() || value.is_number() {
                values.push((value, at));
            }
        }
        values.sort_unstable_by(|(left, _), (right, _)| value_order(left, right));
        self.by_value = Some(values.into_iter().map(|(_, at)| at).collect());
        deadline.check()
    }

    fn within(
        &self,
        docs: &[Arc<Value>],
        ranges: &[Left<'_>],
        deadline: &Deadline,
        ticks: &mut u32,
    ) -> Result<Found<'_>, ExecutionError> {
        let none = Found::These(Cow::Borrowed(&[]));
        let ranges = ranges
            .iter()
            .map(|(path, range)| Some((*path, range.as_ref()?)));
        let Some(ranges) = ranges.collect::<Option<Vec<_>>>() else {
            return Ok(none);
        };
        let mut found = Vec::new();
        let mut test = |at: usize, ranges: &[(&[String], &ValueRange)]| {
            deadline.check_every(ticks)?;
            let mut each = ranges.iter();
            if each.all(|(path, range)| range.contains(value_at(&docs[at], path))) {
                found.push(at);
            }
            Ok::<(), ExecutionError>(())
        };
        let (Some(order), Some(((path, range), others))) = (&self.by_value, ranges.split_first())
        else {
            for at in 0..docs.len() {
                test(at, &ranges)?;
            }
            return Ok(Found::These(Cow::Owned(found)));
        };
        let place = |at: &usize| range.place(value_at(&docs[*at], path));
        let from = order.partition_point(|at| place(at).is_lt());
        let to = order.partition_point(|at| place(at).is_le());
        let within = &order[from..to];
        if within.len() == docs.len() && others.is_empty() {
            return Ok(Found::All);
        }
        for &at in within {
            test(at, others)?;
        }
        Ok(Found::These(Cow::Owned(in_order(found, docs.len()))))
    }
}

/// Positions among `count` in their order: sorted, or marked and read off
/// when they are so many that this is less work.
fn in_order(mut positions: Vec<usize>, count: usize) -> Vec<usize> {
    if positions.len() < count / 8 {
        positions.sort_unstable();
        return positions;
    }
    let mut marked = vec![false; count];
    for at in positions {
        marked[at] = true;
    }
    (0..count).filter(|&at| marked[at]).collect()
}

#[cfg(test)]
#[path = "join_pairs_tests.rs"]
mod tests;
