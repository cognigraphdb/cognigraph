//! One row of a mutation: evaluating it, writing it, and what `RETURN` reads
//! of it.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};

use cognigraph_core::{CogniGraphError, FieldPredicate, GraphBackend, PredicateOp, WriteWatch};
use serde_json::Value;

use crate::ast::{Expr, MutationClause};
use crate::planner::LogicalPlan;

use super::eval::{eval_expr, values_equal};
use super::memory::{MemoryMeter, merged_weight};
use super::run::{RunCx, docs_weight, mentions_var};
use super::{Env, ExecutionError, backend_execution_error as backend_err};

pub(super) enum Attempt {
    Written {
        key: String,
        returned: Option<Value>,
    },
    /// Nothing is written: somebody else has written the document since the
    /// watch began, or one that `UPSERT` had not found.
    Changed,
}

/// What a write did, as `RETURN` sees it.
struct Done {
    key: String,
    old: Value,
    new: Value,
}

pub(super) struct RowWriter<'a> {
    pub backend: &'a dyn GraphBackend,
    mutation: &'a MutationClause,
    projection: Option<&'a Expr>,
    wants_old: bool,
    wants_new: bool,
    /// Raised right before the first write.
    attempted: Option<&'a AtomicBool>,
}

impl<'a> RowWriter<'a> {
    pub fn new(
        plan: &'a LogicalPlan,
        mutation: &'a MutationClause,
        backend: &'a dyn GraphBackend,
        attempted: Option<&'a AtomicBool>,
    ) -> Self {
        let projection = plan.projection.as_ref();
        let returns = |var| projection.is_some_and(|projection| mentions_var(projection, var));
        Self {
            backend,
            mutation,
            projection,
            wants_old: returns("OLD"),
            wants_new: returns("NEW"),
            attempted,
        }
    }

    /// Whether the write reads a document that must not change before it:
    /// the one `UPSERT` finds, or the one returned as `OLD`.
    pub fn reads_document(&self) -> bool {
        match self.mutation {
            MutationClause::Insert { .. } => false,
            MutationClause::Upsert { .. } => true,
            _ => self.wants_old,
        }
    }

    /// Writes the row `env`, unless its document has changed since `watch`
    /// began. `OLD` and `NEW` are read only when `RETURN` may use them, and
    /// then count against the memory budget before the row is written: see
    /// [`Held`]. A row that is written takes the variables along.
    pub async fn write(
        &self,
        env: &mut Env,
        watch: Option<&WriteWatch>,
        cx: &RunCx<'_>,
    ) -> Result<Attempt, ExecutionError> {
        let mut held = Held::new(&cx.memory, self.wants_old, self.wants_new);
        let Some(Done { key, old, new }) = self.document(env, watch, cx, &mut held).await? else {
            // The caller gives back the memory of the whole attempt.
            return Ok(Attempt::Changed);
        };
        held.written();
        let mut returned = None;
        if let Some(projection) = self.projection {
            let mut env = std::mem::take(env);
            env.insert("OLD".to_string(), old.into());
            env.insert("NEW".to_string(), new.into());
            returned = Some(eval_expr(projection, &env, &cx.eval())?);
        }
        held.done();
        Ok(Attempt::Written { key, returned })
    }

    /// To be called right before the store is asked to write: what was read
    /// for the row may have taken until the time was up or the caller gone.
    fn begin_write(&self, cx: &RunCx<'_>) -> Result<(), ExecutionError> {
        cx.deadline.check()?;
        if let Some(attempted) = self.attempted {
            attempted.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    /// `None` when the document has changed.
    async fn document(
        &self,
        env: &Env,
        watch: Option<&WriteWatch>,
        cx: &RunCx<'_>,
        held: &mut Held<'_>,
    ) -> Result<Option<Done>, ExecutionError> {
        let backend = self.backend;
        let collection = self.mutation.collection();
        let value = |expr| eval_expr(expr, env, &cx.eval());
        let done = |key, old, new| Ok(Some(Done { key, old, new }));
        match self.mutation {
            MutationClause::Insert { doc, .. } => {
                let doc = value(doc)?;
                held.new_document(&doc)?;
                self.begin_write(cx)?;
                let (key, new) = self.insert(collection, doc).await.map_err(backend_err)?;
                done(key, Value::Null, new)
            }
            MutationClause::Update { key, with, .. } => {
                let key = document_key_of(&value(key)?, collection)?;
                // Weighing `NEW` takes the document the update starts from.
                let old = self.old(&key, self.wants_old || held.weighs_new()).await?;
                held.old(&old)?;
                let patch = value(with)?;
                let old = held.updated(old, &patch)?;
                self.begin_write(cx)?;
                let write = backend.update_document(collection, &key, patch);
                match unless_changed(watch, &key, write).await? {
                    Some(new) => done(key, old, new),
                    None => Ok(None),
                }
            }
            MutationClause::Replace { key, with, .. } => {
                let key = document_key_of(&value(key)?, collection)?;
                let old = self.old(&key, self.wants_old).await?;
                held.old(&old)?;
                let doc = value(with)?;
                held.new_document(&doc)?;
                self.begin_write(cx)?;
                let write = backend.replace_document(collection, &key, doc);
                match unless_changed(watch, &key, write).await? {
                    Some(new) => done(key, old, new),
                    None => Ok(None),
                }
            }
            MutationClause::Remove { key, .. } => {
                let key = document_key_of(&value(key)?, collection)?;
                let old = self.old(&key, self.wants_old).await?;
                held.old(&old)?;
                self.begin_write(cx)?;
                let write = backend.delete_document(collection, &key);
                match unless_changed(watch, &key, write).await? {
                    // Somebody else has removed it.
                    Some(false) if watch.is_some_and(|watch| watch.changed(&key)) => Ok(None),
                    Some(_) => done(key, old, Value::Null),
                    None => Ok(None),
                }
            }
            MutationClause::Upsert {
                search,
                insert,
                update,
                ..
            } => {
                let found = self.search(&value(search)?, cx).await?;
                if let Some(old) = found {
                    held.old(&old)?;
                    let key = old
                        .get("_key")
                        .and_then(Value::as_str)
                        .ok_or(ExecutionError::InvalidDocumentKey)?
                        .to_string();
                    let patch = value(update)?;
                    let old = held.updated(old, &patch)?;
                    self.begin_write(cx)?;
                    let write = backend.update_document(collection, &key, patch);
                    return match unless_changed(watch, &key, write).await? {
                        Some(new) => done(key, old, new),
                        None => Ok(None),
                    };
                }
                let doc = value(insert)?;
                held.new_document(&doc)?;
                let named = doc.get("_key").and_then(Value::as_str).map(str::to_string);
                self.begin_write(cx)?;
                let write = self.insert(collection, doc);
                let created = match watch {
                    Some(watch) => watch.guard(write).await,
                    None => write.await,
                };
                match created {
                    Ok((key, new)) => done(key, Value::Null, new),
                    // The document in the way may be one the search would
                    // find now, or its value one it would not insert again.
                    Err(error) => {
                        let in_the_way = match &error {
                            CogniGraphError::UniqueViolation { existing, .. } => {
                                Some(existing.as_str())
                            }
                            // Nothing has the empty key. It counts as changed
                            // when the whole collection does, and then a key
                            // the store has made is refused too.
                            CogniGraphError::DocumentConflict(_) => {
                                Some(named.as_deref().unwrap_or_default())
                            }
                            _ => None,
                        };
                        match (watch, in_the_way) {
                            (Some(watch), Some(key)) if watch.changed(key) => Ok(None),
                            _ => Err(backend_err(error)),
                        }
                    }
                }
            }
        }
    }

    /// The first document `UPSERT` searches for, in key order.
    async fn search(
        &self,
        search: &Value,
        cx: &RunCx<'_>,
    ) -> Result<Option<Value>, ExecutionError> {
        let collection = self.mutation.collection();
        let Value::Object(fields) = search else {
            return Err(ExecutionError::InvalidInput(
                "UPSERT search expression must be an object".into(),
            ));
        };
        if fields.is_empty() {
            return Err(ExecutionError::InvalidInput(
                "UPSERT search object must name at least one field".into(),
            ));
        }
        // _key narrows the candidates; every search predicate
        // still applies, using the same equality as the scan.
        // Each search counts as one source row, plus any further
        // candidate it reads.
        let candidates = match fields.get("_key").and_then(Value::as_str) {
            Some(key) => {
                cx.charge(1)?;
                self.backend
                    .get_document(collection, key)
                    .await
                    .map_err(backend_err)?
                    .into_iter()
                    .collect()
            }
            None => {
                // A pushed `== null` also matches a missing field,
                // which the search does not: null fields are checked
                // only here, and then the first candidate may not be
                // the match, so the listing is not cut to one.
                let predicates: Vec<FieldPredicate> = fields
                    .iter()
                    .filter(|(_, value)| !value.is_null())
                    .map(|(field, value)| FieldPredicate {
                        path: vec![field.clone()],
                        op: PredicateOp::Eq,
                        value: value.clone(),
                    })
                    .collect();
                let exact = predicates.len() == fields.len();
                // Like a scan, the listing asks for no more than
                // the source-row cap has left plus one, so a
                // search over the cap is refused having read that
                // many, before its row is written.
                let limit = cx.begin_source_read(exact.then_some(1))?;
                let candidates = self
                    .backend
                    .list_documents_filtered(collection, &predicates, None, limit, None)
                    .await
                    .map_err(backend_err)?;
                cx.charge(candidates.len().max(1))?;
                candidates
            }
        };
        // However they were found, the candidates count against
        // the memory budget while they are held: all of them
        // until the match is chosen, then the match alone, and
        // only if `RETURN` reads it or what becomes of it.
        let searched = if cx.memory.enabled() {
            docs_weight(&candidates)
        } else {
            0
        };
        cx.memory.retain(searched)?;
        let found = candidates.into_iter().find(|doc| {
            fields.iter().all(|(field, expected)| {
                doc.get(field)
                    .is_some_and(|actual| values_equal(actual, expected))
            })
        });
        cx.memory.release(searched);
        Ok(found)
    }

    /// The stored document, or null when there is none or it is not `wanted`.
    async fn old(&self, key: &str, wanted: bool) -> Result<Value, ExecutionError> {
        if !wanted {
            return Ok(Value::Null);
        }
        Ok(self
            .backend
            .get_document(self.mutation.collection(), key)
            .await
            .map_err(backend_err)?
            .unwrap_or(Value::Null))
    }

    /// Inserts `doc` and gives its key, with the stored document if `RETURN`
    /// reads `NEW`.
    async fn insert(
        &self,
        collection: &str,
        doc: Value,
    ) -> cognigraph_core::Result<(String, Value)> {
        if !self.wants_new {
            let id = self.backend.create_document(collection, doc).await?;
            return Ok((id.key, Value::Null));
        }
        let given = doc.get("_key").and_then(Value::as_str).map(str::to_string);
        let new = self.backend.insert_document(collection, doc).await?;
        let key = new.get("_key").and_then(Value::as_str).map(str::to_string);
        Ok((key.or(given).unwrap_or_default(), new))
    }
}

/// Makes the write unless somebody else has written `key` since `watch`
/// began; then nothing is written and the result is `None`.
async fn unless_changed<T>(
    watch: Option<&WriteWatch>,
    key: &str,
    write: impl Future<Output = cognigraph_core::Result<T>>,
) -> Result<Option<T>, ExecutionError> {
    let Some(watch) = watch else {
        return write.await.map(Some).map_err(backend_err);
    };
    match watch.guard(write).await {
        Ok(done) => Ok(Some(done)),
        Err(error) if not_written(&error) && watch.changed(key) => Ok(None),
        Err(error) => Err(backend_err(error)),
    }
}

/// Whether `error` says that nothing was written, for a reason that a change
/// by somebody else can have caused: the refusal itself, a document that is
/// gone, or a value computed before the change that another document holds.
fn not_written(error: &CogniGraphError) -> bool {
    matches!(
        error,
        CogniGraphError::DocumentConflict(_)
            | CogniGraphError::DocumentNotFound { .. }
            | CogniGraphError::UniqueViolation { .. }
    )
}

/// What the memory budget counts for the documents one row holds so that
/// `RETURN` can read `OLD` and `NEW`. A row whose documents do not fit is
/// refused before it is written. Nothing is weighed for a document `RETURN`
/// does not read, or without a budget.
struct Held<'a> {
    memory: &'a MemoryMeter,
    wants_old: bool,
    wants_new: bool,
    old: u64,
    new: u64,
}

impl<'a> Held<'a> {
    fn new(memory: &'a MemoryMeter, wants_old: bool, wants_new: bool) -> Self {
        Self {
            memory,
            wants_old,
            wants_new,
            old: 0,
            new: 0,
        }
    }

    /// Whether `NEW` is to be weighed before the write.
    fn weighs_new(&self) -> bool {
        self.wants_new && self.memory.enabled()
    }

    /// Count the stored document the row starts from; null is none.
    fn old(&mut self, old: &Value) -> Result<(), ExecutionError> {
        if (self.wants_old || self.wants_new) && !old.is_null() {
            self.old = self.memory.retain_value(old)?;
        }
        Ok(())
    }

    /// Count `doc`, which the row is about to store whole, as `NEW`.
    fn new_document(&mut self, doc: &Value) -> Result<(), ExecutionError> {
        if self.wants_new {
            self.new = self.memory.retain_value(doc)?;
        }
        Ok(())
    }

    /// Count what `old` becomes once `patch` is merged into it as `NEW`.
    /// Returns `OLD` as `RETURN` sees it, dropped if it is not read.
    fn updated(&mut self, old: Value, patch: &Value) -> Result<Value, ExecutionError> {
        if self.weighs_new() {
            self.new = merged_weight(&old, patch);
        }
        let old = if self.wants_old {
            old
        } else {
            self.done();
            Value::Null
        };
        self.memory.retain(self.new)?;
        Ok(old)
    }

    /// The row is written: give `NEW` back, so that the room checked for it
    /// is there for what `RETURN` copies from it, and holding it cannot fail
    /// a row that is stored already.
    fn written(&mut self) {
        self.memory.release(std::mem::take(&mut self.new));
    }

    /// The row no longer holds `OLD`.
    fn done(&mut self) {
        self.memory.release(std::mem::take(&mut self.old));
    }
}

/// Accepts a plain key or a full `collection/key` id of the mutation's own
/// collection.
///
/// The id is split once from the left, like `PARSE_IDENTIFIER`, because a key
/// may itself contain `/`. An id that names another collection is refused: the
/// statement would otherwise write to whichever document of the target
/// collection happens to share that key. A key that contains `/`
/// must therefore be given as a full id.
pub(super) fn document_key_of(value: &Value, collection: &str) -> Result<String, ExecutionError> {
    let raw = value.as_str().ok_or(ExecutionError::InvalidDocumentKey)?;
    match raw.split_once('/') {
        None => Ok(raw.to_string()),
        Some((prefix, key)) if prefix == collection && !key.is_empty() => Ok(key.to_string()),
        Some(_) => Err(ExecutionError::MutationKeyOutsideCollection {
            id: raw.to_string(),
            collection: collection.to_string(),
        }),
    }
}
