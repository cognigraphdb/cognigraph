//! Running a mutation: the body gives the rows, or one row without a body,
//! and every row makes one write.
//!
//! The rows are computed before the first write. If somebody else writes a
//! row's document after the body read it, the store refuses the row, and it
//! is computed again from the current documents before the next one is
//! written: see `mutation_again.rs`.

use std::collections::HashSet;
use std::sync::atomic::AtomicBool;

use cognigraph_core::{GraphBackend, WriteWatch, durability};
use serde_json::Value;

use crate::ast::MutationClause;
use crate::planner::LogicalPlan;

use super::materialize::materialize_backend;
use super::mutation_again::{Pinned, asked, is_list, own_writes_are_read, pin, reads};
use super::mutation_write::{Attempt, RowWriter, document_key_of};
use super::pipeline::distinct_values;
use super::run::{RunCx, run_body};
use super::{BindVars, Deadline, Env, ExecutionBudget, ExecutionError, backend_execution_error};

/// How many writes in a row a statement may be refused before it answers a
/// conflict. Each means that somebody else's write went through, so only a
/// statement without a time budget gets here.
const MOST_REFUSALS: u32 = 10_000;

/// Execute a mutation plan. Atomicity is per document. A statement of more
/// than one row commits each row on its own, so a row reads what the rows
/// before it wrote and a failing row keeps them, but a backend that supports
/// it makes the rows durable together, once, when the statement ends, whether
/// it succeeded or failed.
pub(super) async fn execute_mutation(
    plan: &LogicalPlan,
    backend: &dyn GraphBackend,
    bind_vars: &BindVars,
    budget: &ExecutionBudget,
    deadline: Deadline,
    attempted_write: Option<&AtomicBool>,
) -> Result<Vec<Value>, ExecutionError> {
    let mutation = plan
        .mutation
        .as_ref()
        .ok_or_else(|| ExecutionError::Backend("missing mutation clause".into()))?;
    let writer = RowWriter::new(plan, mutation, backend, attempted_write);
    let collection = mutation.collection();
    let mut refusals = 0;
    let out = loop {
        deadline.check()?;
        let cx = RunCx::new(bind_vars, deadline.clone(), budget);
        // An insert has no document that could have changed.
        let body_reads_target =
            !matches!(mutation, MutationClause::Insert { .. }) && reads(plan, collection);
        let watch = match body_reads_target {
            // Before anything is read.
            true => Some(watch_writes(backend, collection).await?),
            false => None,
        };
        let mut sites = materialize_backend(plan, backend, &cx).await?;
        let rows = run_body(plan, Env::new(), &mut sites, &mut 0, &cx, true)?;
        drop(sites);
        let mut statement = Statement {
            plan,
            mutation,
            writer: &writer,
            single: rows.len() == 1,
            cx,
            watch,
            written: HashSet::new(),
            refusals: &mut refusals,
        };
        let out = if rows.len() > 1 {
            let (out, durable) = durability::with_deferred_durability(statement.write(rows)).await;
            // A failed row is the statement's error; making the rows before it
            // durable is still attempted, and its own failure reported otherwise.
            let out = out?;
            durable.map_err(backend_execution_error)?;
            out
        } else {
            statement.write(rows).await?
        };
        if let Some(out) = out {
            break out;
        }
    };
    if !plan.distinct {
        return Ok(out);
    }
    // Every row is written by now; DISTINCT shapes only what is returned,
    // exactly as for a read. No deadline: the writes have happened, and
    // the result must report them.
    distinct_values(out, || Ok(()))
}

async fn watch_writes(
    backend: &dyn GraphBackend,
    collection: &str,
) -> Result<WriteWatch, ExecutionError> {
    backend
        .watch_writes(collection)
        .await
        .map_err(backend_execution_error)
}

enum Row {
    /// With what `RETURN` makes of it.
    Written(Option<Value>),
    /// Its document is gone, or no longer passes the `FILTER`.
    LeftOut,
    /// Nothing is written yet, and another row may take its place.
    StartOver,
}

/// A refused row, computed again.
enum Again<'a> {
    Row(Env, WriteWatch, Box<RunCx<'a>>),
    LeftOut,
    StartOver,
}

struct Statement<'a> {
    plan: &'a LogicalPlan,
    mutation: &'a MutationClause,
    writer: &'a RowWriter<'a>,
    cx: RunCx<'a>,
    /// Since before the body read the collection to write, if it does.
    watch: Option<WriteWatch>,
    /// The body gave one row.
    single: bool,
    /// The keys written so far, if the body reads their collection.
    written: HashSet<String>,
    /// Writes refused since a row was finished.
    refusals: &'a mut u32,
}

impl<'a> Statement<'a> {
    /// Writes the rows in order. `None` if the statement has to start over.
    async fn write(&mut self, rows: Vec<Env>) -> Result<Option<Vec<Value>>, ExecutionError> {
        let mut out = Vec::new();
        for env in rows {
            let mark = self.cx.memory.mark();
            let returned = match self.row(env, mark).await? {
                Row::Written(returned) => returned,
                Row::LeftOut => None,
                Row::StartOver => return Ok(None),
            };
            *self.refusals = 0;
            // What computing the row again has read.
            self.cx.memory.release_to(mark);
            if let Some(value) = returned {
                // Kept until the statement answers, like a read's results.
                // The row is written by now: a value over the budget fails
                // the statement and the row stays written.
                self.cx.memory.retain_value(&value)?;
                out.push(value);
            }
        }
        Ok(Some(out))
    }

    /// `mark` is the memory in use without what the row reads.
    async fn row(&mut self, mut env: Env, mark: u64) -> Result<Row, ExecutionError> {
        // The context is the statement's own until the row is refused.
        let mut attempt = (self.own_watch().await?, None);
        loop {
            let (watch, cx) = &attempt;
            let cx = cx.as_ref().unwrap_or(&self.cx);
            cx.deadline.check()?;
            let watch = watch.as_ref().or(self.watch.as_ref());
            match self.writer.write(&mut env, watch, cx).await? {
                Attempt::Written { key, returned } => {
                    if self.watch.is_some() {
                        self.written.insert(key);
                    }
                    return Ok(Row::Written(returned));
                }
                Attempt::Changed => {}
            }
            *self.refusals += 1;
            if *self.refusals >= MOST_REFUSALS {
                return Err(ExecutionError::Conflict(format!(
                    "somebody else changed the document before each of {MOST_REFUSALS} attempts \
                     to write it"
                )));
            }
            self.cx.memory.release_to(mark);
            attempt = if self.watch.is_none() {
                // The row does not depend on the document: only what the
                // write itself reads is read again.
                (self.own_watch().await?, Some(self.cx.again(self.single)))
            } else {
                match self.again(&env).await? {
                    Again::Row(current, watch, cx) => {
                        env = current;
                        (Some(watch), Some(*cx))
                    }
                    Again::LeftOut => return Ok(Row::LeftOut),
                    Again::StartOver => return Ok(Row::StartOver),
                }
            };
        }
    }

    /// A watch for one row, if only the write itself reads its document.
    async fn own_watch(&self) -> Result<Option<WriteWatch>, ExecutionError> {
        if self.watch.is_some() || !self.writer.reads_document() {
            return Ok(None);
        }
        let collection = self.mutation.collection();
        watch_writes(self.writer.backend, collection)
            .await
            .map(Some)
    }

    /// Computes a row again whose document somebody else has changed.
    async fn again(&self, env: &Env) -> Result<Again<'a>, ExecutionError> {
        let (plan, backend) = (self.plan, self.writer.backend);
        let collection = self.mutation.collection();
        if self.written.is_empty() && is_list(plan, collection) {
            return Ok(Again::StartOver);
        }
        // Rows of this statement are not somebody else's, whichever of its
        // watches they are written under.
        let watching = watch_writes(backend, collection);
        let watch = match &self.watch {
            Some(first) => first.guard(watching).await?,
            None => watching.await?,
        };
        let pinned = pin(plan, collection, env);
        let plan = pinned.as_ref().map_or(plan, |pinned| &pinned.plan);
        // Analyzed for the filters its sources are read with.
        let cx = self.cx.again(self.single).with_analyze(plan);
        let mut sites = materialize_backend(plan, backend, &cx).await?;
        let mut rows = run_body(plan, Env::new(), &mut sites, &mut 0, &cx, true)?;
        let before = asked(self.mutation, env, &self.cx);
        if pinned.is_none() {
            rows.retain(|row| asked(self.mutation, row, &cx)[0] == before[0]);
        }
        let same = rows
            .iter()
            .position(|row| asked(self.mutation, row, &cx) == before);
        if let Some(same) = same {
            return Ok(Again::Row(rows.swap_remove(same), watch, Box::new(cx)));
        }
        let gone = rows.is_empty();
        if gone && self.is_deleted(pinned.as_ref()).await? {
            return Ok(Again::LeftOut);
        }
        // Which of several rows is it? One found by its key alone may be
        // another row for a document that is already written.
        let unclear =
            rows.len() > 1 || !gone && pinned.is_none() && self.may_be_written(before[0].as_ref());
        if unclear || own_writes_are_read(plan, collection, env, &cx, &self.written, gone) {
            if self.written.is_empty() {
                return Ok(Again::StartOver);
            }
            return Err(ExecutionError::Conflict(format!(
                "a document of `{collection}` was changed by others after this statement had \
                 written documents the row for it is computed from"
            )));
        }
        Ok(match rows.pop() {
            Some(row) => Again::Row(row, watch, Box::new(cx)),
            None => Again::LeftOut,
        })
    }

    /// Whether the document that the row is of does not exist any more.
    async fn is_deleted(&self, row: Option<&Pinned>) -> Result<bool, ExecutionError> {
        let Some((collection, key)) = row.and_then(|row| row.document.as_ref()) else {
            return Ok(false);
        };
        let document = self.writer.backend.get_document(collection, key).await;
        Ok(document.map_err(backend_execution_error)?.is_none())
    }

    /// Whether the statement may have written the document that a row asks
    /// for. What an `UPSERT` searches for does not name one.
    fn may_be_written(&self, asked: Option<&Value>) -> bool {
        asked
            .and_then(|key| document_key_of(key, self.mutation.collection()).ok())
            .is_none_or(|key| self.written.contains(&key))
    }
}
