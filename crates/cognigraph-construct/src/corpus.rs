//! A run's chunks, each case-folded once and indexed by id.
//!
//! Proposal and judging look phrases up across a whole space's chunks many
//! times per run (per gap, per trigger, per attempt, per neuron). Folding
//! the text once and finding chunks by id keeps that work proportional to
//! the corpus instead of to gaps x triggers x corpus bytes.

use std::collections::HashMap;

use crate::types::Chunk;

#[cfg(test)]
thread_local! {
    static FOLDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Chunk texts this thread has case-folded (tests count folds per run).
#[cfg(test)]
pub(crate) fn folds() -> usize {
    FOLDS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn reset_folds() {
    FOLDS.with(|count| count.set(0));
}

/// Case-fold one chunk's text, the way every phrase lookup compares.
pub(crate) fn fold(text: &str) -> String {
    #[cfg(test)]
    FOLDS.with(|count| count.set(count.get() + 1));
    text.to_lowercase()
}

/// Chunks with their case-folded text, built once per run.
pub struct FoldedCorpus<'a> {
    chunks: &'a [Chunk],
    folded: Vec<String>,
    by_id: HashMap<&'a str, usize>,
}

impl<'a> FoldedCorpus<'a> {
    pub fn new(chunks: &'a [Chunk]) -> Self {
        let mut by_id = HashMap::with_capacity(chunks.len());
        for (index, chunk) in chunks.iter().enumerate() {
            by_id.entry(chunk.id.as_str()).or_insert(index);
        }
        Self {
            chunks,
            folded: chunks.iter().map(|chunk| fold(&chunk.text)).collect(),
            by_id,
        }
    }

    pub fn chunks(&self) -> &'a [Chunk] {
        self.chunks
    }

    /// The chunk with this id (the first, should ids repeat).
    pub fn get(&self, id: &str) -> Option<&'a Chunk> {
        self.by_id.get(id).map(|&index| &self.chunks[index])
    }

    /// Each chunk with its folded text, in corpus order.
    pub fn iter(&self) -> impl Iterator<Item = (&'a Chunk, &str)> + '_ {
        self.chunks
            .iter()
            .zip(self.folded.iter().map(String::as_str))
    }

    /// Whether any chunk contains `needle`, which must already be folded.
    pub fn contains_folded(&self, needle: &str) -> bool {
        self.folded.iter().any(|text| text.contains(needle))
    }
}

#[cfg(test)]
#[path = "corpus_tests.rs"]
mod tests;
