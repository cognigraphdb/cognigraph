//! Checks on a provider's successful answer before its vectors are used.
//!
//! A vector stored on the wrong document, or one of the wrong length, is
//! committed without an error and breaks vector search later, so a provider
//! hands back vectors only when the answer holds exactly one per input, in
//! input order, none empty, all of one length, and that length the
//! provider's dimension: the configured one, else the one its first accepted
//! answer showed. Anything else is a [`crate::ProviderError`].

use std::sync::OnceLock;

use anyhow::Result;

use crate::ProviderError;

/// A provider's vector length: configured, or learned from its first
/// accepted answer and kept for the provider's lifetime.
#[derive(Debug, Default)]
pub(crate) struct Dimension {
    configured: Option<usize>,
    learned: OnceLock<usize>,
}

impl Dimension {
    pub(crate) fn new(configured: Option<usize>) -> Self {
        Self {
            configured,
            learned: OnceLock::new(),
        }
    }

    /// The known length, if any.
    pub(crate) fn get(&self) -> Option<usize> {
        self.configured.or_else(|| self.learned.get().copied())
    }

    /// Accept `vectors` as the answer for `inputs` inputs, in input order,
    /// or refuse it. The first accepted answer sets the dimension when none
    /// was configured.
    pub(crate) fn check(
        &self,
        provider: &str,
        vectors: Vec<Vec<f64>>,
        inputs: usize,
    ) -> Result<Vec<Vec<f64>>> {
        if vectors.len() != inputs {
            return Err(refused(format!(
                "{provider} returned {} embeddings for {inputs} inputs",
                vectors.len()
            )));
        }
        let Some(first) = vectors.first() else {
            return Ok(vectors);
        };
        let length = first.len();
        for (input, vector) in vectors.iter().enumerate() {
            if vector.is_empty() {
                return Err(refused(format!(
                    "{provider} returned an empty embedding for input {input}"
                )));
            }
            if vector.len() != length {
                return Err(refused(format!(
                    "{provider} returned embeddings of different lengths ({length} and {})",
                    vector.len()
                )));
            }
        }
        let known = self
            .configured
            .unwrap_or_else(|| *self.learned.get_or_init(|| length));
        if known != length {
            return Err(refused(format!(
                "{provider} returned {length}-dimensional embeddings; its embeddings are \
                 {known}-dimensional"
            )));
        }
        Ok(vectors)
    }
}

/// Put an answer's vectors in input order by their `index`. When no item
/// carries an index the answer's order is kept; an index on only some items,
/// an index used twice, one past the inputs or an input left without one is
/// refused.
pub(crate) fn place_by_index(
    provider: &str,
    items: Vec<(Option<usize>, Vec<f64>)>,
    inputs: usize,
) -> Result<Vec<Vec<f64>>> {
    let indexed = items.iter().filter(|(index, _)| index.is_some()).count();
    if indexed == 0 {
        return Ok(items.into_iter().map(|(_, vector)| vector).collect());
    }
    if indexed != items.len() {
        return Err(refused(format!(
            "{provider} returned some embeddings with an index and some without"
        )));
    }
    let mut placed: Vec<Option<Vec<f64>>> = vec![None; inputs];
    for (index, vector) in items {
        let index = index.expect("every item has an index");
        let Some(slot) = placed.get_mut(index) else {
            return Err(refused(format!(
                "{provider} returned index {index} for {inputs} inputs"
            )));
        };
        if slot.replace(vector).is_some() {
            return Err(refused(format!(
                "{provider} returned index {index} more than once"
            )));
        }
    }
    let present = placed.iter().filter(|slot| slot.is_some()).count();
    if present != inputs {
        return Err(refused(format!(
            "{provider} returned {present} embeddings for {inputs} inputs"
        )));
    }
    Ok(placed.into_iter().flatten().collect())
}

fn refused(message: String) -> anyhow::Error {
    ProviderError::failure(message)
}
