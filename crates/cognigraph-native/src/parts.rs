//! A map in parts that its copies share until one of them changes: a reader
//! keeps the map as it was for the price of a copy of the list of parts, and a
//! writer copies the parts it changes meanwhile, not the map.

use std::collections::HashMap;
use std::sync::Arc;

pub(crate) const PARTS: usize = 256;

#[derive(Clone)]
pub(crate) struct Parts<T>(Vec<Arc<HashMap<Arc<str>, T>>>);

impl<T> Default for Parts<T> {
    fn default() -> Self {
        Self(vec![Arc::default(); PARTS])
    }
}

impl<T> Parts<T> {
    /// An empty map with room for `entries`.
    pub(crate) fn with_room_for(entries: usize) -> Self {
        let room = entries / PARTS;
        let part = || Arc::new(HashMap::with_capacity(room + room / 8));
        Self((0..PARTS).map(|_| part()).collect())
    }

    fn part(&self, name: &str) -> &HashMap<Arc<str>, T> {
        &self.0[part_of(name)]
    }

    pub(crate) fn get(&self, name: &str) -> Option<&T> {
        self.part(name).get(name)
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.part(name).contains_key(name)
    }

    /// The name as the map has it.
    pub(crate) fn name(&self, name: &str) -> Option<&Arc<str>> {
        Some(self.part(name).get_key_value(name)?.0)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Arc<str>, &T)> {
        self.0.iter().flat_map(|part| part.iter())
    }

    pub(crate) fn len(&self) -> usize {
        self.0.iter().map(|part| part.len()).sum()
    }

    /// How many parts are not those of `other`.
    #[cfg(test)]
    pub(crate) fn unshared_with(&self, other: &Self) -> usize {
        let pairs = self.0.iter().zip(&other.0);
        pairs.filter(|(a, b)| !Arc::ptr_eq(a, b)).count()
    }

    #[cfg(test)]
    pub(crate) fn largest(&self) -> usize {
        self.0.iter().map(|part| part.len()).max().unwrap_or(0)
    }
}

impl<T: Clone> Parts<T> {
    /// The part that has or would have `name`, for a change.
    pub(crate) fn part_mut(&mut self, name: &str) -> &mut HashMap<Arc<str>, T> {
        Arc::make_mut(&mut self.0[part_of(name)])
    }
}

/// Spreads names over the parts. The maps have a hash of their own that
/// resists chosen names; names chosen to share a part only make it larger.
fn part_of(name: &str) -> usize {
    let hash = name.as_bytes().chunks(8).fold(0u64, |hash, chunk| {
        let mut word = [0; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        (hash.rotate_left(5) ^ u64::from_le_bytes(word)).wrapping_mul(0x517c_c1b7_2722_0a95)
    });
    (hash >> 56) as usize % PARTS
}
