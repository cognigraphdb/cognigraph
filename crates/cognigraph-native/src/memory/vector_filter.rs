//! The filter of a vector search: which documents are searched at all, and
//! whether a candidate's row still belongs in the answer.

use std::collections::{BTreeMap, HashMap};

use cognigraph_core::{
    PredicateSet, Result, SearchHit, VectorSearchOpts, scoring::score_descending,
};
use serde_json::Value;

use super::NativeBackend;
use super::candidates::Candidates;
use super::helpers::cosine_in_range;
use super::paged_read::PagedRead;
use crate::metrics::FILTER_WALKS;
use crate::row_form::Form;
use crate::sidecar::{FilterSet, Nearest, SidecarView, set_name};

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

/// The same if judging the nearest `most` finds enough, and what that took.
/// Each scan looks at all vectors, however few of them it is to find, so it is
/// to find twice as many as are expected to do: `expected` at first, and then
/// what those judged so far let expect. The rest is not tried when `most` would
/// not do even if two more of those had passed: when few did, that is chance.
fn among_nearest(
    view: &SidecarView,
    query_vector: &[f64],
    opts: &VectorSearchOpts,
    expected: Option<usize>,
    most: usize,
    passes: impl Fn(&str) -> Result<bool>,
) -> Result<(Option<Vec<String>>, Nearest)> {
    let take = take(opts);
    let mut work = Nearest::default();
    let mut judged: HashMap<String, bool> = HashMap::new();
    let least = take.saturating_mul(4);
    let twice = |expected: usize| expected.saturating_mul(2).max(least).min(most);
    let mut reach = twice(expected.unwrap_or(0));
    while reach >= take {
        let nearest = view.scan_top(query_vector, reach, opts.model_name.as_deref(), |_| true);
        work.scans += 1;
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
                break;
            }
        }
        (work.judged, work.passed) = (judged.len(), passing.len());
        if passing.len() == take || every {
            return Ok((Some(passing), work));
        }
        let at_best = Nearest {
            passed: work.passed + 2,
            ..work
        };
        if reach == most || at_best.reach(take) > most {
            break;
        }
        reach = twice(work.reach(take));
    }
    Ok((None, work))
}

/// The documents that can pass a filter.
pub(super) enum CanPass {
    /// Those that an index names.
    Named(Candidates),
    /// Any of the collection, which holds this many.
    Any(usize),
}

impl NativeBackend {
    /// The same in paged mode, where no document is in memory and judging one
    /// reads its row. The nearest are judged first, which finds enough soon
    /// when many documents pass. When few do, all that can pass are judged:
    /// the documents an index names, or else the whole collection in one
    /// walk. What a walk finds is kept for the next search with the filter;
    /// an index finds it again as fast. A walk is also made once the scans for
    /// the nearest and the judging of them have cost as much. The answer is the
    /// same every way.
    pub(super) fn paged_candidates(
        &self,
        collection_name: &str,
        view: &SidecarView,
        read: &PagedRead<'_>,
        can_pass: CanPass,
        query_vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<String>> {
        let filter = PredicateSet::new(&opts.filter);
        let take = take(opts);
        let passes = |key: &str| -> Result<bool> {
            let doc = read.document(collection_name, key)?;
            Ok(doc.is_some_and(|doc| filter.matches(&doc)))
        };
        let (name, judge) = match &can_pass {
            CanPass::Named(found) => (None, found.keys.len()),
            CanPass::Any(_) => (set_name(&opts.filter), view.vectors()),
        };
        let all_that_pass = || {
            view.passing(name.as_deref(), passes, |found| match &can_pass {
                CanPass::Named(named) => {
                    for key in &named.keys {
                        if passes(key)? {
                            found(key);
                        }
                    }
                    Ok(())
                }
                CanPass::Any(_) => {
                    FILTER_WALKS.add_one();
                    #[cfg(test)]
                    self.filtered_scans
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let rows = read.snapshot();
                    rows.for_each_document(collection_name, Form::Read, |key, doc| {
                        if filter.matches(&doc) {
                            found(&key);
                        }
                        Ok(())
                    })
                }
            })
        };
        let best_of = |set: &FilterSet| {
            let model = opts.model_name.as_deref();
            let scored = view.scan_set(query_vector, take, model, set);
            scored.into_iter().map(|(_, key)| key).collect()
        };

        // Either set saves work and is not needed for the answer. A row that
        // cannot be read on the way to it fails the search below, if it is.
        if let (Some(name), CanPass::Any(documents)) = (&name, &can_pass) {
            if let Ok(Some(set)) = view.known(name, take, passes) {
                return Ok(best_of(&set));
            }
            if view.walk_pays(name, *documents)
                && let Ok(set) = all_that_pass()
            {
                return Ok(best_of(&set));
            }
        }
        // At most a quarter of the work that judging all of them is.
        let expected = name.as_ref().and_then(|name| view.last_reach(name, take));
        let (found, work) = among_nearest(view, query_vector, opts, expected, judge / 4, passes)?;
        #[cfg(test)]
        self.nearest_scans
            .fetch_add(work.scans as u64, std::sync::atomic::Ordering::SeqCst);
        if let Some(found) = found {
            if let Some(name) = &name {
                view.found_near(name, work);
            }
            return Ok(found);
        }
        Ok(best_of(&*all_that_pass()?))
    }

    /// The hits among `candidates`: they are ranked by their stored vectors,
    /// and only the documents of the best are read. One that cannot be read
    /// fails the search.
    pub(super) fn best_of_candidates(
        &self,
        collection_name: &str,
        read: &PagedRead<'_>,
        candidates: Vec<String>,
        query_vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        let mut scored = Vec::new();
        for key in candidates {
            let vector = read.vector(collection_name, &key)?;
            let numbers = vector.as_ref().and_then(|vector| vector.numbers());
            let score = numbers.and_then(|numbers| cosine_in_range(query_vector, &numbers));
            let enough = |score: &f64| opts.threshold.is_none_or(|least| *score >= least);
            scored.extend(score.filter(enough).map(|score| (score, key)));
        }
        // Equal scores keep the order of the candidates.
        scored.sort_by(|a, b| score_descending(a.0, b.0));
        scored.truncate(opts.limit);
        let mut hits = Vec::new();
        for (score, key) in scored {
            let row = read.snapshot().read_document(collection_name, &key)?;
            hits.extend(row.map(|(document, _)| SearchHit {
                document,
                score,
                source: Some("native".into()),
            }));
        }
        Ok(hits)
    }
}

#[cfg(test)]
#[path = "vector_filter_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "vector_filter_sets_tests.rs"]
mod sets_tests;

#[cfg(test)]
#[path = "vector_filter_costs_tests.rs"]
mod costs_tests;

#[cfg(test)]
#[path = "vector_filter_moments_tests.rs"]
mod moments_tests;
