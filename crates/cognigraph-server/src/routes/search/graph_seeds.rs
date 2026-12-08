//! One traversal budget for all the seeds of a graph-augmented request.
//!
//! Each backend traversal has its own path and byte budget, but a request
//! expands up to `seed_limit` seeds. Here the paths and document bytes of
//! every seed's traversal are added up against the same limits: once a
//! seed's paths do not fit, it and every later seed stay unexpanded. Every
//! seed left unexpanded, for that or because its own traversal failed, is
//! named in the response's `unexpanded_seeds` warning.

use std::collections::HashMap;
use std::sync::Arc;

use cognigraph_core::{
    CogniGraphError, MAX_TRAVERSAL_BYTES, MAX_TRAVERSAL_PATHS, TraversalPath, json_text_len,
};
use serde_json::{Value, json};

/// Warning code: seeds whose graph neighbourhood is missing from the results.
pub(super) const UNEXPANDED_SEEDS: &str = "unexpanded_seeds";

#[derive(Default)]
pub(super) struct SeedBudget {
    paths: usize,
    bytes: usize,
    spent: bool,
    unexpanded: Vec<(String, String)>,
}

impl SeedBudget {
    /// Whether `seed` may be traversed; once the budget is spent it is
    /// recorded as unexpanded instead.
    pub(super) fn admits(&mut self, seed: &str) -> bool {
        if self.spent {
            self.unexpanded.push((seed.to_string(), spent_reason()));
        }
        !self.spent
    }

    /// Charge `seed`'s paths. When they do not fit, the budget is spent and
    /// the seed is recorded as unexpanded; its paths must not be used.
    pub(super) fn charge(&mut self, seed: &str, paths: &[TraversalPath]) -> bool {
        let count = self.paths.saturating_add(paths.len());
        let bytes = self.bytes.saturating_add(paths_bytes(paths));
        if count > MAX_TRAVERSAL_PATHS || bytes > MAX_TRAVERSAL_BYTES {
            self.spent = true;
            self.unexpanded.push((seed.to_string(), spent_reason()));
            return false;
        }
        (self.paths, self.bytes) = (count, bytes);
        true
    }

    /// Record a seed whose own traversal failed.
    pub(super) fn failed(&mut self, seed: &str, error: &CogniGraphError) {
        self.unexpanded.push((seed.to_string(), error.to_string()));
    }

    /// The `unexpanded_seeds` warning, when any seed was left unexpanded.
    pub(super) fn warning(&self) -> Option<Value> {
        if self.unexpanded.is_empty() {
            return None;
        }
        let seeds: Vec<Value> = self
            .unexpanded
            .iter()
            .map(|(seed, reason)| json!({"document_id": seed, "reason": reason}))
            .collect();
        Some(json!({
            "code": UNEXPANDED_SEEDS,
            "message": format!(
                "{} seed(s) were not expanded through the graph; their rows carry no graph \
                 neighbours or facts",
                seeds.len()
            ),
            "seeds": seeds,
        }))
    }
}

fn spent_reason() -> String {
    format!(
        "the request's traversal budget ({MAX_TRAVERSAL_PATHS} paths and {} MiB of documents \
         across all seeds) was spent; lower seed_limit or max_depth",
        MAX_TRAVERSAL_BYTES >> 20
    )
}

/// JSON bytes of the documents along `paths`, each occurrence counted, each
/// shared document measured once.
fn paths_bytes(paths: &[TraversalPath]) -> usize {
    let mut sizes: HashMap<*const Value, usize> = HashMap::new();
    let mut size = |document: &Arc<Value>| -> usize {
        *sizes
            .entry(Arc::as_ptr(document))
            .or_insert_with(|| json_text_len(document))
    };
    paths
        .iter()
        .flat_map(|path| path.vertices.iter().chain(&path.edges))
        .fold(0usize, |total, document| {
            total.saturating_add(size(document))
        })
}
