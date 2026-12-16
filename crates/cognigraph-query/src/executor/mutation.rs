use serde_json::Value;

use crate::ast::MutationClause;
use crate::planner::LogicalPlan;
use cognigraph_core::{FieldPredicate, GraphBackend, PredicateOp};

use super::eval::{eval_expr, values_equal};
use super::materialize::materialize_backend;
use super::memory::{MemoryMeter, merged_weight};
use super::pipeline::distinct_values;
use super::run::{RunCx, docs_weight, mentions_var, run_body};
use super::{BindVars, Deadline, Env, ExecutionBudget, ExecutionError};

/// Execute a mutation plan: the positional body produces the row set (or
/// one synthetic row for standalone mutations), then one backend operation
/// runs per row. Atomicity is per document. `OLD` and `NEW` are read from
/// the backend only when `RETURN` may use them, and then count against the
/// memory budget before the row is written: see [`Held`].
///
/// A statement of more than one row still commits each row on its own, so a
/// row reads what the rows before it wrote and a failing row keeps them, but
/// a backend that supports it makes the rows durable together, once, when
/// the statement ends, whether it succeeded or failed.
pub(super) async fn execute_mutation(
    plan: &LogicalPlan,
    backend: &dyn GraphBackend,
    bind_vars: &BindVars,
    budget: &ExecutionBudget,
    deadline: Deadline,
) -> Result<Vec<Value>, ExecutionError> {
    let mutation = plan
        .mutation
        .as_ref()
        .ok_or_else(|| ExecutionError::Backend("missing mutation clause".into()))?;
    let cx = RunCx::new(bind_vars, deadline.clone(), budget);
    let mut materialized = materialize_backend(plan, backend, &cx).await?;
    let mut site = 0usize;
    let kept = run_body(plan, Env::new(), &mut materialized, &mut site, &cx, true)?;

    let backend_err = super::backend_execution_error;
    let returns = |var: &str| {
        plan.projection
            .as_ref()
            .is_some_and(|projection| mentions_var(projection, var))
    };
    let (wants_old, wants_new) = (returns("OLD"), returns("NEW"));
    let many = kept.len() > 1;
    let rows = async {
        let mut out = Vec::new();
        for mut env in kept {
            deadline.check()?;
            let mut held = Held::new(&cx.memory, wants_old, wants_new);
            let (old, new) = match mutation {
                MutationClause::Insert { doc, collection } => {
                    let doc_value = eval_expr(doc, &env, &cx.eval())?;
                    held.new_document(&doc_value)?;
                    let id = backend
                        .create_document(collection, doc_value)
                        .await
                        .map_err(backend_err)?;
                    let new = if wants_new {
                        read(backend, collection, &id.key).await?
                    } else {
                        Value::Null
                    };
                    (Value::Null, new)
                }
                MutationClause::Update {
                    key,
                    with,
                    collection,
                } => {
                    let key = document_key_of(&eval_expr(key, &env, &cx.eval())?, collection)?;
                    // Weighing `NEW` takes the document the update starts from.
                    let old = if wants_old || held.weighs_new() {
                        read(backend, collection, &key).await?
                    } else {
                        Value::Null
                    };
                    held.old(&old)?;
                    let patch = eval_expr(with, &env, &cx.eval())?;
                    let old = held.updated(old, &patch)?;
                    let new = backend
                        .update_document(collection, &key, patch)
                        .await
                        .map_err(backend_err)?;
                    (old, new)
                }
                MutationClause::Replace {
                    key,
                    with,
                    collection,
                } => {
                    let key = document_key_of(&eval_expr(key, &env, &cx.eval())?, collection)?;
                    let old = if wants_old {
                        read(backend, collection, &key).await?
                    } else {
                        Value::Null
                    };
                    held.old(&old)?;
                    let doc = eval_expr(with, &env, &cx.eval())?;
                    held.new_document(&doc)?;
                    let new = backend
                        .replace_document(collection, &key, doc)
                        .await
                        .map_err(backend_err)?;
                    (old, new)
                }
                MutationClause::Remove { key, collection } => {
                    let key = document_key_of(&eval_expr(key, &env, &cx.eval())?, collection)?;
                    let old = if wants_old {
                        read(backend, collection, &key).await?
                    } else {
                        Value::Null
                    };
                    held.old(&old)?;
                    backend
                        .delete_document(collection, &key)
                        .await
                        .map_err(backend_err)?;
                    (old, Value::Null)
                }
                MutationClause::Upsert {
                    search,
                    insert,
                    update,
                    collection,
                } => {
                    let search_value = eval_expr(search, &env, &cx.eval())?;
                    let Value::Object(search_fields) = &search_value else {
                        return Err(ExecutionError::InvalidInput(
                            "UPSERT search expression must be an object".into(),
                        ));
                    };
                    if search_fields.is_empty() {
                        return Err(ExecutionError::InvalidInput(
                            "UPSERT search object must name at least one field".into(),
                        ));
                    }
                    let matches_search = |doc: &Value| {
                        search_fields.iter().all(|(field, expected)| {
                            doc.get(field)
                                .is_some_and(|actual| values_equal(actual, expected))
                        })
                    };
                    // _key narrows the candidates; every search predicate
                    // still applies, using the same equality as the scan.
                    // Each search counts as one source row, plus any further
                    // candidate it reads.
                    let candidates = match search_fields.get("_key").and_then(Value::as_str) {
                        Some(key) => {
                            cx.charge(1)?;
                            backend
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
                            let predicates: Vec<FieldPredicate> = search_fields
                                .iter()
                                .filter(|(_, value)| !value.is_null())
                                .map(|(field, value)| FieldPredicate {
                                    path: vec![field.clone()],
                                    op: PredicateOp::Eq,
                                    value: value.clone(),
                                })
                                .collect();
                            let exact = predicates.len() == search_fields.len();
                            // Like a scan, the listing asks for no more than
                            // the source-row cap has left plus one, so a
                            // search over the cap is refused having read that
                            // many, before its row is written.
                            let limit = cx.begin_source_read(exact.then_some(1))?;
                            let candidates = backend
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
                    let existing = candidates.into_iter().find(matches_search);
                    cx.memory.release(searched);
                    if let Some(old) = &existing {
                        held.old(old)?;
                    }
                    match existing {
                        Some(old) => {
                            let key = old
                                .get("_key")
                                .and_then(Value::as_str)
                                .ok_or(ExecutionError::InvalidDocumentKey)?
                                .to_string();
                            let patch = eval_expr(update, &env, &cx.eval())?;
                            let old = held.updated(old, &patch)?;
                            let new = backend
                                .update_document(collection, &key, patch)
                                .await
                                .map_err(backend_err)?;
                            (old, new)
                        }
                        None => {
                            let doc = eval_expr(insert, &env, &cx.eval())?;
                            held.new_document(&doc)?;
                            let id = backend
                                .create_document(collection, doc)
                                .await
                                .map_err(backend_err)?;
                            let new = if wants_new {
                                read(backend, collection, &id.key).await?
                            } else {
                                Value::Null
                            };
                            (Value::Null, new)
                        }
                    }
                }
            };
            held.written();
            if let Some(projection) = &plan.projection {
                env.insert("OLD".to_string(), old.into());
                env.insert("NEW".to_string(), new.into());
                // Kept until the statement answers, like a read's results.
                // The row is written by now: a value over the budget fails
                // the statement and the row stays written.
                let value = eval_expr(projection, &env, &cx.eval())?;
                drop(env);
                held.done();
                cx.memory.retain_value(&value)?;
                out.push(value);
            }
        }
        Ok(out)
    };
    let out = if many {
        let (out, durable) = cognigraph_core::durability::with_deferred_durability(rows).await;
        // A failed row is the statement's error; making the rows before it
        // durable is still attempted, and its own failure reported otherwise.
        let out = out?;
        durable.map_err(backend_err)?;
        out
    } else {
        rows.await?
    };
    if !plan.distinct {
        return Ok(out);
    }
    // Every row is written by now; DISTINCT shapes only what is returned,
    // exactly as for a read. No deadline: the writes have happened, and
    // the result must report them.
    distinct_values(out, || Ok(()))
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

/// The stored document, or null when there is none.
async fn read(
    backend: &dyn GraphBackend,
    collection: &str,
    key: &str,
) -> Result<Value, ExecutionError> {
    Ok(backend
        .get_document(collection, key)
        .await
        .map_err(super::backend_execution_error)?
        .unwrap_or(Value::Null))
}

/// Accepts a plain key or a full `collection/key` id of the mutation's own
/// collection.
///
/// The id is split once from the left, like `PARSE_IDENTIFIER`, because a key
/// may itself contain `/`. An id that names another collection is refused: the
/// statement would otherwise write to whichever document of the target
/// collection happens to share that key. A key that contains `/`
/// must therefore be given as a full id.
fn document_key_of(value: &Value, collection: &str) -> Result<String, ExecutionError> {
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
