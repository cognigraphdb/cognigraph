//! The filter of a vector search: which documents are searched at all, and
//! whether a candidate's row still belongs in the answer.

use std::collections::{BTreeMap, HashMap, HashSet};

use cognigraph_core::{
    PredicateSet, Result, SearchHit, VectorSearchOpts, scoring::score_descending,
};
use serde_json::Value;

use super::NativeBackend;
use super::candidates::Candidates;
use super::helpers::cosine_from_values;
use super::paged_read::PagedRead;
use crate::row_form::Form;
use crate::sidecar::SidecarView;

/// How many candidates a search ranks exactly.
fn take(opts: &VectorSearchOpts) -> usize {
    opts.limit.saturating_mul(4).max(32)
}

/// Stage 1 of a sidecar search: the keys of the best candidates that pass,
/// best first.
pub(super) fn nearest(
    view: &SidecarView,
    query_vector: &[f64],
    opts: &VectorSearchOpts,
    passes: impl Fn(&str) -> bool + Sync,
) -> Vec<String> {
    let model = opts.model_name.as_deref();
    let scored = view.scan_top(query_vector, take(opts), model, passes);
    scored.into_iter().map(|(_, key)| key).collect()
}

/// The same among the resident documents that pass the filter.
pub(super) fn among(
    view: &SidecarView,
    docs: &BTreeMap<String, Value>,
    query_vector: &[f64],
    opts: &VectorSearchOpts,
) -> Vec<String> {
    let filter = PredicateSet::new(&opts.filter);
    nearest(view, query_vector, opts, |key| {
        docs.get(key).is_some_and(|doc| filter.matches(doc))
    })
}

impl NativeBackend {
    /// The same in paged mode, where no document is in memory and judging one
    /// reads its row. The nearest are judged first, which finds enough soon
    /// when many documents pass. When few do, all that can pass are judged:
    /// the documents an index names, or else the whole collection in one
    /// walk. The answer is the same either way.
    pub(super) fn paged_candidates(
        &self,
        collection_name: &str,
        view: &SidecarView,
        read: &PagedRead<'_>,
        named: Option<Candidates>,
        query_vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<String>> {
        let filter = PredicateSet::new(&opts.filter);
        let model = opts.model_name.as_deref();
        let take = take(opts);
        let passes = |key: &str| -> Result<bool> {
            let doc = read.document(collection_name, key)?;
            Ok(doc.is_some_and(|doc| filter.matches(&doc)))
        };
        let named = named.map(|found| found.keys);
        let all = named.as_ref().map_or(view.vectors(), Vec::len);

        let mut judged: HashMap<String, bool> = HashMap::new();
        // At most a quarter of the work that judging all of them is.
        let most = all / 4;
        let mut reach = take.saturating_mul(4).min(most);
        while reach >= take {
            let nearest = view.scan_top(query_vector, reach, model, |_| true);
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
            read.snapshot()
                .for_each_document(collection_name, Form::Read, |key, doc| {
                    if filter.matches(&doc) {
                        passing.insert(key);
                    }
                    Ok(())
                })?;
        }
        Ok(nearest(view, query_vector, opts, |key| {
            passing.contains(key)
        }))
    }

    /// The exact score of a candidate and its document as a read returns it,
    /// both from the one stored row, if it reaches the threshold.
    pub(super) fn ranked(
        &self,
        row: Value,
        query_vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Option<(f64, Value)> {
        let score = cosine_from_values(query_vector, row.get("embedding")?.as_array()?)?;
        if opts.threshold.is_some_and(|least| score < least) {
            return None;
        }
        Some((score, self.without_vector(row)))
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
