//! Which rows pass a filter, kept with the sidecar file whose rows they are.
//!
//! Finding them can take a walk of the whole collection. A file never changes,
//! and a row written since it was built is taken from the delta instead, so
//! what is known of the file's rows holds for as long as the file is used,
//! whatever is written. Of the rows in the delta, a search judges those written
//! since the last search with the filter.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use cognigraph_core::{FieldPredicate, Result};
use lru::LruCache;

use super::SidecarView;
use crate::build_gate::BuildGates;
use crate::metrics::FILTER_REUSES;

/// The longest filter, in bytes of JSON, whose rows are kept.
const LONGEST_FILTER: usize = 4096;
/// What the sets of a small file may take, in bytes: some thousand filters.
const LEAST_SHARE: usize = 1024 * 1024;
/// For how many filters the work done without a set is counted.
const COUNTED_FILTERS: usize = 1024;
/// How many written rows are judged in the time that one of the nearest takes,
/// which a scan has to find first and which lies anywhere in the store: three
/// to eight were measured.
const WRITTEN_FOR_ONE_NEAR: usize = 4;
/// How many numbers of vectors are scanned in the time that one row is judged
/// by its key, on four to ten processors. A vector counts as 500 more than it
/// has, for what is done once for each.
const SCANNED_FOR_ONE_JUDGED: usize = 125_000;

/// The rows that pass one filter, as a view has them.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct FilterSet {
    /// Numbers of rows of the file, in order; see [`super::VectorSidecar::row`].
    pub(super) rows: Arc<[u32]>,
    /// Keys of rows written since.
    pub(super) written: HashSet<Arc<str>>,
    /// The last write that is taken into account.
    writes: u64,
}

/// The sets of one file, the least recently used of which give way.
pub(super) struct FilterSets {
    kept: Mutex<Kept>,
    /// Searches that need the same rows found wait for the first of them.
    searches: BuildGates,
}

struct Kept {
    sets: LruCache<String, (Arc<FilterSet>, usize)>,
    bytes: usize,
    most: usize,
    /// By the hash of a filter, what searches did because they did not use a
    /// set. Two filters that share a hash share it, which only makes a walk for
    /// one of them come early, or a search look farther than it has to.
    near: LruCache<u64, Near>,
}

/// What searches with one filter did among the nearest rows.
#[derive(Debug, Clone, Copy, Default)]
struct Near {
    /// Rows judged and scans made since the last walk.
    judged: usize,
    scans: usize,
    /// The last of those searches.
    last: Nearest,
}

/// What one search did to find rows that pass among the nearest.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Nearest {
    pub(crate) judged: usize,
    /// How many of those passed.
    pub(crate) passed: usize,
    pub(crate) scans: usize,
}

impl Nearest {
    /// Among how many of the nearest rows `take` that pass are to be expected.
    pub(crate) fn reach(&self, take: usize) -> usize {
        take.saturating_mul(self.judged) / self.passed.max(1)
    }
}

impl Kept {
    fn near(&self, filter: &str) -> Near {
        self.near.peek(&hash(filter)).copied().unwrap_or_default()
    }
}

impl FilterSets {
    /// For a file of `rows` rows. The sets may take 16 bytes for each, about
    /// what its key does. One set takes at most four, and about 20 for each row
    /// in the delta that passes, which is a tenth of the rows before the file
    /// is built again: so any set can be kept, and no search waits for one
    /// that it then has to find itself.
    pub(super) fn new(rows: usize) -> Self {
        Self {
            kept: Mutex::new(Kept {
                sets: LruCache::unbounded(),
                bytes: 0,
                most: rows.saturating_mul(16).max(LEAST_SHARE),
                near: LruCache::unbounded(),
            }),
            searches: BuildGates::default(),
        }
    }

    // Sets are whole or absent, so a panic elsewhere spoils none of them.
    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, filter: &str) -> Option<Arc<FilterSet>> {
        self.kept().sets.get(filter).map(|(set, _)| set.clone())
    }

    /// Keeps `set`, unless a later one is there.
    fn put(&self, filter: &str, set: &Arc<FilterSet>) {
        // The entry, its key and the parts of the set, roughly.
        let size =
            256 + filter.len() + set.rows.len() * size_of::<u32>() + set.written.capacity() * 20;
        let mut kept = self.kept();
        match kept.sets.peek(filter) {
            Some((later, _)) if later.writes > set.writes => return,
            Some((_, size)) => kept.bytes -= *size,
            None => {}
        }
        kept.near.pop(&hash(filter));
        kept.sets.put(filter.to_string(), (set.clone(), size));
        kept.bytes += size;
        while kept.bytes > kept.most {
            let Some((_, (_, size))) = kept.sets.pop_lru() else {
                break;
            };
            kept.bytes -= size;
        }
    }
}

fn hash(filter: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    filter.hash(&mut hasher);
    hasher.finish()
}

/// `filter` as the name of its set, or `None` when it is too long to be one.
pub(crate) fn set_name(filter: &[FieldPredicate]) -> Option<String> {
    let mut text = Bounded(Vec::new());
    serde_json::to_writer(&mut text, filter).ok()?;
    String::from_utf8(text.0).ok()
}

/// Takes a filter's text and gives up on a long one early.
struct Bounded(Vec<u8>);

impl std::io::Write for Bounded {
    fn write(&mut self, text: &[u8]) -> std::io::Result<usize> {
        if self.0.len() + text.len() > LONGEST_FILTER {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(text);
        Ok(text.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl SidecarView {
    /// The rows of this view that pass the filter named `name`, if another
    /// search found them and to use them is less work than to judge the nearest
    /// rows, for a search that needs `take` of them.
    pub(crate) fn known(
        &self,
        name: &str,
        take: usize,
        passes: impl Fn(&str) -> Result<bool>,
    ) -> Result<Option<Arc<FilterSet>>> {
        match self.file.filter_sets.get(name) {
            Some(known) if !self.nearest_are_less(name, &known, take) => {
                self.brought_here(name, known, passes).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// Whether to judge the rows written since `known` takes longer than to find
    /// `take` that pass among the nearest, of which about ten times as many are
    /// judged when one in ten passes. What searches have judged that way since
    /// counts too, so that it does not go on when no more is written.
    fn nearest_are_less(&self, name: &str, known: &FilterSet, take: usize) -> bool {
        let passing = known.rows.len() + known.written.len();
        let nearest = take.saturating_mul(self.vectors()) / passing.max(1);
        let judged = self.file.filter_sets.kept().near(name).judged;
        let near = nearest.saturating_add(judged);
        let least = near.saturating_mul(WRITTEN_FOR_ONE_NEAR);
        // The rows are counted only when there were that many writes.
        self.delta.writes.saturating_sub(known.writes) > least as u64
            && self.written_after(known.writes).count() > least
    }

    fn written_after(&self, write: u64) -> impl Iterator<Item = &Arc<str>> {
        let rows = self.delta.rows.iter();
        rows.filter(move |(_, last)| last.number > write)
            .map(|(key, _)| key)
    }

    /// The set `known` as it is in this view, kept for the next search.
    fn brought_here(
        &self,
        name: &str,
        known: Arc<FilterSet>,
        passes: impl Fn(&str) -> Result<bool>,
    ) -> Result<Arc<FilterSet>> {
        let set = if known.writes == self.delta.writes {
            known
        } else {
            let set = Arc::new(self.as_of_this_view(&known, passes)?);
            self.file.filter_sets.put(name, &set);
            set
        };
        FILTER_REUSES.add_one();
        Ok(set)
    }

    /// The set `known` of another moment, earlier or later, as it is in this
    /// view: the rows written between the two are judged here.
    fn as_of_this_view(
        &self,
        known: &FilterSet,
        passes: impl Fn(&str) -> Result<bool>,
    ) -> Result<FilterSet> {
        let mut set = known.clone();
        let mut rows = Vec::new();
        let earlier = known.writes.min(self.delta.writes);
        // Which rows were written after this view was taken is known from the
        // delta of now. It may name some that `known` does not have yet; they
        // are judged like the others.
        let now = match known.writes > self.delta.writes {
            true => Some(self.file.view()?.delta),
            false => None,
        };
        for (key, last) in now.as_ref().unwrap_or(&self.delta).rows.iter() {
            if last.number <= earlier {
                continue;
            }
            match self.delta.rows.get(key) {
                // No vector, so no search finds it.
                Some(row) if row.vector.is_none() => {}
                Some(_) => {
                    if passes(key)? {
                        set.written.insert(key.clone());
                    } else {
                        set.written.remove(key);
                    }
                }
                // Not written yet: the row of the file counts, which a walk
                // after the write did not report.
                None => {
                    if let Some(row) = self.file.row(key)
                        && set.rows.binary_search(&row).is_err()
                        && passes(key)?
                    {
                        rows.push(row);
                    }
                }
            }
        }
        if !rows.is_empty() {
            rows.extend_from_slice(&set.rows);
            rows.sort_unstable();
            set.rows = rows.into();
        }
        set.writes = self.delta.writes;
        Ok(set)
    }

    /// Notes what a search with the filter named `name` did that found enough
    /// among the nearest rows.
    pub(crate) fn found_near(&self, name: &str, search: Nearest) {
        let mut kept = self.file.filter_sets.kept();
        let near = kept.near.get_or_insert_mut(hash(name), Near::default);
        near.judged += search.judged;
        near.scans += search.scans;
        near.last = search;
        if kept.near.len() > COUNTED_FILTERS {
            kept.near.pop_lru();
        }
    }

    /// Among how many of the nearest rows the last search with the filter
    /// would have found `take` that pass, if one is noted.
    pub(crate) fn last_reach(&self, name: &str, take: usize) -> Option<usize> {
        let mut kept = self.file.filter_sets.kept();
        let near = kept.near.get(&hash(name))?;
        Some(near.last.reach(take))
    }

    /// Whether what is noted for the filter comes to what a walk over
    /// `documents` costs. To judge a row by its key takes about as long as two
    /// rows of a walk, so half of them do. One search is told so and makes the
    /// walk.
    pub(crate) fn walk_pays(&self, name: &str, documents: usize) -> bool {
        let mut kept = self.file.filter_sets.kept();
        let Some(near) = kept.near.get_mut(&hash(name)) else {
            return false;
        };
        let scanned = near.scans.saturating_mul(self.scan_in_judged_rows());
        let pays = near.judged.saturating_add(scanned) >= (documents / 2).max(1);
        if pays {
            (near.judged, near.scans) = (0, 0);
        }
        pays
    }

    /// How many rows are judged in the time that one scan of all vectors takes.
    fn scan_in_judged_rows(&self) -> usize {
        self.vectors().saturating_mul(self.file.dim + 500) / SCANNED_FOR_ONE_JUDGED
    }

    /// The rows of this view that pass a filter: those another search found, or
    /// else those whose keys `find` reports. They are kept under `name`, when
    /// there is one, for the searches after this and those that wait for it.
    pub(crate) fn passing(
        &self,
        name: Option<&str>,
        passes: impl Fn(&str) -> Result<bool>,
        find: impl FnOnce(&mut dyn FnMut(&str)) -> Result<()>,
    ) -> Result<Arc<FilterSet>> {
        let search = || -> Result<Arc<FilterSet>> {
            let mut rows = Vec::new();
            let mut written = HashSet::new();
            find(&mut |key| match self.delta.rows.name(key) {
                Some(name) => _ = written.insert(name.clone()),
                None => rows.extend(self.file.row(key)),
            })?;
            rows.sort_unstable();
            Ok(Arc::new(FilterSet {
                rows: rows.into(),
                written,
                writes: self.delta.writes,
            }))
        };
        let Some(name) = name else {
            return search();
        };
        let sets = &self.file.filter_sets;
        sets.searches.exclusive(name, || {
            if let Some(known) = sets.get(name) {
                return self.brought_here(name, known, passes);
            }
            let set = search()?;
            sets.put(name, &set);
            Ok(set)
        })
    }
}

#[cfg(test)]
#[path = "filter_sets_tests.rs"]
mod tests;
