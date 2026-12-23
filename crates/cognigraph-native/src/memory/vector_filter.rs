//! The filter of a vector search: which documents are searched at all, and
//! whether a candidate's row still belongs in the answer.

use std::collections::{HashMap, HashSet};

use cognigraph_core::{
    PredicateSet, Result, SearchHit, VectorSearchOpts, scoring::score_descending,
};
use serde_json::Value;

use super::NativeBackend;
use super::helpers::{collection, cosine_from_values};
use crate::sidecar::VectorSidecar;

impl NativeBackend {
    /// Stage 1 of a sidecar search: the keys of the best candidates among
    /// the documents that pass the filter, best first.
    pub(super) fn sidecar_candidates(
        &self,
        collection_name: &str,
        sidecar: &VectorSidecar,
        query_vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<String>> {
        let take = opts.limit.saturating_mul(4).max(32);
        let model = opts.model_name.as_deref();
        let scored = if opts.filter.is_empty() {
            sidecar.scan_top(query_vector, take, model, |_| true)
        } else if self.paged() {
            return self.paged_candidates(collection_name, sidecar, query_vector, take, opts);
        } else {
            let state = self.read_state()?;
            let docs = collection(&state, collection_name)?;
            let filter = PredicateSet::new(&opts.filter);
            sidecar.scan_top(query_vector, take, model, |key| {
                docs.get(key).is_some_and(|doc| filter.matches(doc))
            })
        };
        Ok(scored.into_iter().map(|(_, key)| key).collect())
    }

    /// The same in paged mode, where no document is in memory and judging one
    /// reads its row. The nearest are judged first, which finds enough soon
    /// when many documents pass. When few do, all that can pass are judged:
    /// the documents an index names, or else the whole collection in one
    /// walk. The answer is the same either way.
    fn paged_candidates(
        &self,
        collection_name: &str,
        sidecar: &VectorSidecar,
        query_vector: &[f64],
        take: usize,
        opts: &VectorSearchOpts,
    ) -> Result<Vec<String>> {
        let filter = PredicateSet::new(&opts.filter);
        let model = opts.model_name.as_deref();
        let passes = |key: &str| -> Result<bool> {
            let doc = self.fetch_paged(collection_name, key)?;
            Ok(doc.is_some_and(|doc| filter.matches(&doc)))
        };
        let named = self
            .indexed_candidates(collection_name, &opts.filter)?
            .map(|found| found.keys);
        let all = named.as_ref().map_or(sidecar.vectors(), Vec::len);

        let mut judged: HashMap<String, bool> = HashMap::new();
        // At most a quarter of the work that judging all of them is.
        let most = all / 4;
        let mut reach = take.saturating_mul(4).min(most);
        while reach >= take {
            let nearest = sidecar.scan_top(query_vector, reach, model, |_| true);
            let every = nearest.len() < reach;
            let mut passing = Vec::new();
            for (_, key) in nearest {
                let pass = match judged.get(&key) {
                    Some(pass) => *pass,
                    None => {
                        let pass = passes(&key)?;
                        judged.insert(key.clone(), pass);
                        pass
                    }
                };
                if pass {
                    passing.push(key);
                }
                if passing.len() == take {
                    return Ok(passing);
                }
            }
            if every {
                return Ok(passing);
            }
            if reach == most {
                break;
            }
            reach = reach.saturating_mul(4).min(most);
        }

        let mut passing = HashSet::new();
        if let Some(named) = named {
            for key in named {
                if passes(&key)? {
                    passing.insert(key);
                }
            }
        } else {
            #[cfg(test)]
            self.filtered_scans
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.require_store()?
                .for_each_document(collection_name, |key, doc| {
                    if filter.matches(&self.without_vector(doc)) {
                        passing.insert(key);
                    }
                    Ok(())
                })?;
        }
        let scored = sidecar.scan_top(query_vector, take, model, |key| passing.contains(key));
        Ok(scored.into_iter().map(|(_, key)| key).collect())
    }

    /// The exact score of a candidate and its document as a read returns it,
    /// both from the one stored row, if that row has the model, passes the
    /// filter and reaches the threshold: it can have changed since the scan.
    pub(super) fn ranked(
        &self,
        row: Value,
        query_vector: &[f64],
        opts: &VectorSearchOpts,
        filter: &PredicateSet<'_>,
    ) -> Option<(f64, Value)> {
        let model = row.get("model_name").and_then(Value::as_str);
        if opts.model_name.is_some() && model != opts.model_name.as_deref() {
            return None;
        }
        let score = cosine_from_values(query_vector, row.get("embedding")?.as_array()?)?;
        if opts.threshold.is_some_and(|least| score < least) {
            return None;
        }
        let document = self.without_vector(row);
        filter.matches(&document).then_some((score, document))
    }
}

/// The best `limit` of the ranked candidates; equal scores keep their order.
pub(super) fn best_hits(mut scored: Vec<(f64, Value)>, limit: usize) -> Vec<SearchHit> {
    scored.sort_by(|a, b| score_descending(a.0, b.0));
    scored.truncate(limit);
    let hit = |(score, document)| SearchHit {
        document,
        score,
        source: Some("native".into()),
    };
    scored.into_iter().map(hit).collect()
}

#[cfg(test)]
#[path = "vector_filter_tests.rs"]
mod tests;
