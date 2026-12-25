//! Queries, vector and text search, and the vector of a text.

use std::collections::HashMap;

use cognigraph_core::{
    CogniGraphError, FieldPredicate, PredicateOp, QueryLanguage, VectorSearchOpts,
};
use cognigraph_query::{Control, ExecutionError, QueryMode};
use mlua::prelude::*;
use serde_json::{Value, json};

use super::{Graph, answer, write_denied};
use crate::arguments::Arguments;
use crate::failure::{Cause, Failed};

const WRITES_IN_A_TRANSACTION: &str = "a query cannot write inside graph.transaction: read with \
                                       it, and write with graph.update_document and the others";

/// `graph.query(query, bind_vars?)`: the rows. It writes only when scripts
/// may; a declared language cannot authorize opaque query text.
pub(super) fn query(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    let host = &graph.host;
    if host.backend.query_language() != QueryLanguage::Cgql {
        return Err(Failed::Raised(Cause::Denied {
            operation: call.operation,
            required_scope: "a backend with parsed CGQL support",
        }));
    }
    let query = call.text("query")?;
    let bind_vars = call.optional_object("bind_vars")?.unwrap_or_default();
    call.end()?;
    let bind_vars: HashMap<String, Value> = bind_vars.into_iter().collect();
    // The writes of a statement are made while it runs, and those of a
    // transaction only when it has ended.
    let transaction = graph.transaction();
    let mode = if host.allow_writes && transaction.is_none() {
        QueryMode::ReadWrite
    } else {
        QueryMode::ReadOnly
    };
    let control = call.control;
    let budget = control.query_budget()?;
    let store = graph.reader();
    let run = cognigraph_query::parse_and_execute_backend_controlled(
        &query,
        &*store,
        &bind_vars,
        mode,
        budget,
        Control {
            cancellation: Some(control.query_cancellation()),
            attempted_write: Some(control.write_attempt()),
            allow: None,
        },
    );
    let done = control.block_on(&host.handle, run)?;
    graph.has_room()?;
    match done {
        Ok(rows) => answer(call, &Value::Array(rows)),
        Err(ExecutionError::MutationNotAllowed) if host.allow_writes => {
            Err(Failed::option(call.operation, WRITES_IN_A_TRANSACTION))
        }
        Err(ExecutionError::MutationNotAllowed) => Err(write_denied(call.operation)),
        Err(error) => {
            let error = error.into_error(&control.budget());
            Err(Failed::binding(call.operation, error))
        }
    }
}

/// `graph.similarity(collection, vector, options)`: the nearest documents.
pub(super) fn similarity(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    let collection = call.text("collection")?;
    let vector: Vec<f64> = call.list("vector")?;
    let mut options = call.options(&["threshold", "limit", "model_name", "filter"])?;
    let filter = options.list::<Comparison>("filter")?.unwrap_or_default();
    let filter = filter
        .into_iter()
        .map(Comparison::predicate)
        .collect::<Result<_, _>>()
        .map_err(|text| options.wrong(text))?;
    let opts = VectorSearchOpts {
        threshold: Some(
            options
                .number_within("threshold", -1.0..=1.0)?
                .unwrap_or(0.7),
        ),
        limit: options.rows(0, 10)?,
        model_name: options.text("model_name")?,
        filter,
    };
    let store = graph.reader();
    let read = store.vector_search(&collection, &vector, &opts);
    let hits = graph.read(call.operation, read)?;
    answer(call, &crate::values::json(&hits)?)
}

/// One item of `filter`: `{ field = "at.year", op = ">=", value = 2020 }`.
/// All of them must hold for a document, as in the `filter` of
/// `VECTOR_SEARCH`.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Comparison {
    /// A field, or a path of fields with dots between them.
    field: String,
    /// Equality when it is left out.
    op: Option<String>,
    #[serde(default, deserialize_with = "given")]
    value: Option<Value>,
}

/// Tells a `null` that was given from a value that was not.
fn given<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<Value>, D::Error> {
    serde::Deserialize::deserialize(value).map(Some)
}

impl Comparison {
    fn predicate(self) -> Result<FieldPredicate, String> {
        let Self { field, op, value } = self;
        let op = match op.as_deref() {
            None | Some("==") => PredicateOp::Eq,
            Some("!=") => PredicateOp::Ne,
            Some("<") => PredicateOp::Lt,
            Some("<=") => PredicateOp::Le,
            Some(">") => PredicateOp::Gt,
            Some(">=") => PredicateOp::Ge,
            Some("IN" | "in") => PredicateOp::In,
            Some(other) => {
                return Err(format!(
                    "`filter` compares `{field}` with \"{other}\"; there is ==, !=, <, <=, >, >= \
                     and IN"
                ));
            }
        };
        let path: Vec<String> = field.split('.').map(str::to_string).collect();
        if path.iter().any(String::is_empty) {
            return Err(format!("`filter` names no field with \"{field}\""));
        }
        let Some(value) = value else {
            return Err(format!(
                "`filter` compares `{field}` with nothing: a `value` is missing, and a null is \
                 graph.null"
            ));
        };
        if op == PredicateOp::In && !value.is_array() {
            return Err(format!("`filter` needs a list for `{field}` with IN"));
        }
        Ok(FieldPredicate { path, op, value })
    }
}

/// `graph.text_search(collection, query, options)`: the best matches (BM25).
pub(super) fn text_search(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    let (collection, query) = (call.text("collection")?, call.text("query")?);
    let mut options = call.options(&["fields", "limit"])?;
    let fields = options.list("fields")?;
    let fields = fields.unwrap_or_else(|| vec!["title".to_string(), "content".to_string()]);
    let limit = options.rows(0, 10)?;
    let store = graph.reader();
    let read = store.text_search(&collection, &query, &fields, limit);
    let hits = graph.read(call.operation, read)?;
    answer(call, &crate::values::json(&hits)?)
}

/// `graph.embed(text)`: the vector that finds documents close to the text.
pub(super) fn embed(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    let text = call.text("text")?;
    call.end()?;
    let Some(embedder) = &graph.host.embedder else {
        let error = CogniGraphError::ProviderNotConfigured {
            provider: "embedding",
            setting: "COGNIGRAPH_EMBEDDING_PROVIDER",
        };
        return Err(Failed::binding(call.operation, error));
    };
    let vector = graph.read(call.operation, embedder(text))?;
    answer(call, &json!(vector))
}
