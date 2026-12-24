//! The hits of a `VECTOR_SEARCH` source, each a document with its cosine
//! similarity under `_score`, best first. A backend uses its own index; the
//! in-memory engine scores its rows.

use cognigraph_core::scoring::{
    check_query_vector_length, check_query_vector_not_empty, check_query_vector_range,
    embedding_in_range, score_descending,
};
use cognigraph_core::{GraphBackend, PredicateSet, VectorSearchOpts};
use serde_json::{Value, json};

use super::eval::eval_expr;
use super::materialize::env_with;
use super::run::RunCx;
use super::{Env, ExecutionError, InMemoryDataset, backend_execution_error};
use crate::ast::Expr;

/// One `VECTOR_SEARCH(collection, vector)` and what to ask it for.
pub(super) struct VectorSource<'a> {
    pub var: &'a str,
    pub collection: &'a str,
    pub vector: &'a Expr,
    pub opts: VectorSearchOpts,
}

impl VectorSource<'_> {
    pub(super) async fn search_backend<B: GraphBackend + ?Sized>(
        &self,
        backend: &B,
        cx: &RunCx<'_>,
    ) -> Result<Vec<Env>, ExecutionError> {
        let query_vector = self.query_vector(cx)?;
        // Planning and the query vector may have used up the time budget, or
        // the caller may have cancelled: a search that cannot be kept is not
        // started.
        cx.begin_source_read(None)?;
        let hits = backend
            .vector_search(self.collection, &query_vector, &self.opts)
            .await
            .map_err(backend_execution_error)?;
        cx.charge(hits.len())?;
        let row = |hit: cognigraph_core::SearchHit| self.row(hit.document, hit.score);
        Ok(hits.into_iter().map(row).collect())
    }

    pub(super) fn search_memory(
        &self,
        dataset: &InMemoryDataset,
        cx: &RunCx<'_>,
    ) -> Result<Vec<Env>, ExecutionError> {
        let query_vector = self.query_vector(cx)?;
        // Native's checks, in Native's order: an empty query, then its range,
        // then (once the collection is found) a length no scored vector has.
        check_query_vector_not_empty(&query_vector).map_err(backend_execution_error)?;
        check_query_vector_range(&query_vector).map_err(backend_execution_error)?;
        let rows = dataset.collection(self.collection)?;
        check_query_vector_length(
            self.collection,
            query_vector.len(),
            rows.iter()
                .filter_map(|row| scored_embedding(row).map(|e| e.len())),
        )
        .map_err(backend_execution_error)?;
        let filter = PredicateSet::new(&self.opts.filter);
        let model = self.opts.model_name.as_deref();
        let mut scored = rows
            .iter()
            .filter(|row| model.is_none() || row.get("model_name").and_then(Value::as_str) == model)
            .filter(|row| filter.matches(row))
            .filter_map(|row| {
                let score = cosine_similarity(&query_vector, &scored_embedding(row)?)?;
                Some((score, row))
            })
            .collect::<Vec<_>>();
        scored.sort_by(|a, b| score_descending(a.0, b.0));
        scored.truncate(self.opts.limit);
        cx.charge(scored.len())?;
        let row = |(score, row): (f64, &Value)| self.row(row.clone(), score);
        Ok(scored.into_iter().map(row).collect())
    }

    fn query_vector(&self, cx: &RunCx<'_>) -> Result<Vec<f64>, ExecutionError> {
        let value = eval_expr(self.vector, &Env::new(), &cx.eval())?;
        vector_from_value(&value).ok_or(ExecutionError::ExpectedVector)
    }

    fn row(&self, mut document: Value, score: f64) -> Env {
        if let Value::Object(fields) = &mut document {
            fields.insert("_score".to_string(), json!(score));
        }
        env_with(self.var, document)
    }
}

/// A row's embedding as vector search scores it: a numeric array in range.
fn scored_embedding(row: &Value) -> Option<Vec<f64>> {
    row.get("embedding")
        .and_then(vector_from_value)
        .filter(|embedding| embedding_in_range(embedding))
}

fn vector_from_value(value: &Value) -> Option<Vec<f64>> {
    value
        .as_array()?
        .iter()
        .map(Value::as_f64)
        .collect::<Option<Vec<_>>>()
}

fn cosine_similarity(left: &[f64], right: &[f64]) -> Option<f64> {
    if left.is_empty() || left.len() != right.len() {
        return None;
    }
    let dot = left.iter().zip(right).map(|(a, b)| a * b).sum::<f64>();
    let left_norm = left.iter().map(|v| v * v).sum::<f64>().sqrt();
    let right_norm = right.iter().map(|v| v * v).sum::<f64>().sqrt();
    if left_norm == 0.0 || right_norm == 0.0 {
        return None;
    }
    Some(dot / (left_norm * right_norm))
}
