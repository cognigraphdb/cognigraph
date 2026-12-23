//! The hits of a `TEXT_SEARCH` source, each a document with its BM25 score
//! under `_score`, best first. A backend uses its own index; the in-memory
//! engine computes the same scores from its rows (see [`super::bm25`]).

use cognigraph_core::text::validate_text_search_fields;
use cognigraph_core::{GraphBackend, SearchHit};
use serde_json::{Value, json};

use super::eval::eval_expr;
use super::limit::validation;
use super::materialize::env_with;
use super::run::RunCx;
use super::{Env, ExecutionError, InMemoryDataset, backend_execution_error, bm25};
use crate::ast::Expr;
use crate::validation::ValidationError;

/// One `TEXT_SEARCH(collection, query, fields)` and how many hits to read.
pub(super) struct TextSource<'a> {
    pub var: &'a str,
    pub collection: &'a str,
    pub query: &'a Expr,
    pub fields: &'a Expr,
    pub top_k: usize,
}

impl TextSource<'_> {
    pub(super) async fn search_backend<B: GraphBackend + ?Sized>(
        &self,
        backend: &B,
        cx: &RunCx<'_>,
    ) -> Result<Vec<Env>, ExecutionError> {
        let (query, fields, limit) = self.begin(cx)?;
        let hits = backend
            .text_search(self.collection, &query, &fields, limit)
            .await
            .map_err(backend_execution_error)?;
        self.rows(hits, cx)
    }

    pub(super) fn search_memory(
        &self,
        dataset: &InMemoryDataset,
        cx: &RunCx<'_>,
    ) -> Result<Vec<Env>, ExecutionError> {
        let (query, fields, limit) = self.begin(cx)?;
        validate_text_search_fields(&fields).map_err(backend_execution_error)?;
        let rows = dataset.collection(self.collection)?;
        let hits = bm25::search(rows, &query, &fields, limit)
            .into_iter()
            .map(|(score, row)| SearchHit {
                document: rows[row].clone(),
                score,
                source: None,
            })
            .collect();
        self.rows(hits, cx)
    }

    /// The query, the fields and the number of hits to ask for, once the
    /// time budget and the caller still allow a search to start.
    fn begin(&self, cx: &RunCx<'_>) -> Result<(String, Vec<String>, usize), ExecutionError> {
        let value = |expr| eval_expr(expr, &Env::new(), &cx.eval());
        let refused = || validation(ValidationError::InvalidTextSearchInput);
        let Value::String(query) = value(self.query)? else {
            return Err(refused());
        };
        let fields = field_names(&value(self.fields)?).ok_or_else(refused)?;
        let limit = cx.begin_source_read(Some(self.top_k))?;
        Ok((query, fields, limit.unwrap_or(self.top_k)))
    }

    fn rows(&self, hits: Vec<SearchHit>, cx: &RunCx<'_>) -> Result<Vec<Env>, ExecutionError> {
        cx.charge(hits.len())?;
        let row = |hit: SearchHit| {
            let mut document = hit.document;
            if let Value::Object(fields) = &mut document {
                fields.insert("_score".to_string(), json!(hit.score));
            }
            env_with(self.var, document)
        };
        Ok(hits.into_iter().map(row).collect())
    }
}

/// A nonempty array of strings.
fn field_names(value: &Value) -> Option<Vec<String>> {
    let names = value.as_array().filter(|names| !names.is_empty())?;
    names
        .iter()
        .map(|name| name.as_str().map(str::to_string))
        .collect()
}
