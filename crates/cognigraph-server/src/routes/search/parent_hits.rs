//! How one retrieval leg's several hits for the same parent document count
//! in hybrid fusion. Chunk rows and side views both point at a parent through
//! `document_id`, so a leg can return one parent many times while the BM25 leg
//! returns it once.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ParentHits {
    /// Every hit adds its own reciprocal rank to its parent, so a parent
    /// with many matching chunks collects several contributions.
    Sum,
    /// Only a parent's best hit counts, at that hit's rank in the leg. The
    /// default: a leg then gives each parent at most one contribution, as
    /// the BM25 leg always does.
    #[default]
    Best,
    /// The leg is reduced to its distinct parents first, ranked 0, 1, 2, ...
    /// in the order their best hits appear.
    Collapsed,
}

/// The ranks one leg contributes, in the order the leg returned its hits.
pub(super) struct LegRanks {
    mode: ParentHits,
    seen: HashSet<String>,
}

impl LegRanks {
    pub(super) fn new(mode: ParentHits) -> Self {
        Self {
            mode,
            seen: HashSet::new(),
        }
    }

    /// The rank the hit at `position` in its leg contributes for `parent`,
    /// or `None` when it contributes nothing because the parent already has.
    pub(super) fn rank(&mut self, parent: &str, position: usize) -> Option<usize> {
        match self.mode {
            ParentHits::Sum => Some(position),
            ParentHits::Best => self.seen.insert(parent.to_owned()).then_some(position),
            ParentHits::Collapsed => {
                let rank = self.seen.len();
                self.seen.insert(parent.to_owned()).then_some(rank)
            }
        }
    }
}
