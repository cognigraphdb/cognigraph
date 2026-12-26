//! Stage 1 of a vector search: the best candidates among the quantized
//! vectors of a sidecar.

use rayon::prelude::*;

use super::{
    DeltaSlot, FilterSet, HEADER_LEN, SidecarView, VectorSidecar, Written, quantize, slot_len,
};
use crate::parts::Parts;

impl SidecarView {
    /// The lengths of the vectors this sidecar searches: the base file's
    /// dimension when the base holds slots, and those of vectors written
    /// since its build. A base slot deleted since the build still counts
    /// until the next rebuild.
    pub(crate) fn dimensions(&self) -> Vec<usize> {
        let mut dimensions = Vec::new();
        if !self.file.keys.is_empty() {
            dimensions.push(self.file.dim);
        }
        let extras = self.file.extras.iter().map(|(_, slot)| slot.values.len());
        dimensions.extend(extras);
        let written = self
            .delta
            .rows
            .iter()
            .filter_map(|(_, row)| row.vector.as_ref());
        dimensions.extend(written.map(|slot| slot.values.len()));
        dimensions
    }

    /// How many vectors a scan looks at, to within the rows written since the
    /// file was built.
    pub(crate) fn vectors(&self) -> usize {
        self.file.keys.len() + self.file.extras.len()
    }

    /// Stage-1 scan over the mmap'd base (keys shadowed by the delta are
    /// skipped) plus the delta itself. Returns the top `take` candidates
    /// as (approx_score, key), best first. The model, including an explicit
    /// empty one, and `passes` apply to both populations before truncation.
    pub(crate) fn scan_top(
        &self,
        query: &[f64],
        take: usize,
        model: Option<&str>,
        passes: impl Fn(&str) -> bool + Sync,
    ) -> Vec<(f64, String)> {
        let Some(probe) = Probe::new(query, take, model) else {
            return Vec::new();
        };
        let slots = self.file.keys.len();
        let base = (0..slots)
            .into_par_iter()
            .with_min_len(crate::topk::split_len(slots));
        self.scan(&probe, base, self.file.extras.iter(), &passes, &passes)
    }

    /// The same among the rows of `set`, without a look at any other.
    pub(crate) fn scan_set(
        &self,
        query: &[f64],
        take: usize,
        model: Option<&str>,
        set: &FilterSet,
    ) -> Vec<(f64, String)> {
        let Some(probe) = Probe::new(query, take, model) else {
            return Vec::new();
        };
        let slots = self.file.keys.len();
        let (base, extras) = set
            .rows
            .split_at(set.rows.partition_point(|row| (*row as usize) < slots));
        // A few rows are not worth waking other threads for.
        let base = base
            .par_iter()
            .with_min_len(crate::topk::split_len(base.len()).max(1024))
            .map(|row| *row as usize);
        let extras = extras
            .iter()
            .map(|row| &self.file.extras[*row as usize - slots]);
        let written = |key: &str| set.written.contains(key);
        self.scan(&probe, base, extras, |_| true, written)
    }

    /// The best of the slots `base`, of the rows `extras` held apart and of
    /// the delta. `in_file` decides about rows of the file, `written` about
    /// those of the delta.
    fn scan<'a>(
        &'a self,
        probe: &Probe<'_>,
        base: impl ParallelIterator<Item = usize>,
        extras: impl Iterator<Item = &'a (String, DeltaSlot)>,
        in_file: impl Fn(&str) -> bool + Sync,
        written: impl Fn(&str) -> bool,
    ) -> Vec<(f64, String)> {
        let file = &self.file;
        // Nothing is looked up in an empty delta.
        let delta = Some(&self.delta.rows).filter(|delta| delta.len() > 0);
        // Keys are copied for the kept base candidates only. The file holds
        // one length; a query of another searches only the rows in memory.
        let mut candidates: Vec<(f64, String)> = if probe.values.len() == file.dim {
            file.scan_base(probe, base, delta, &in_file)
                .into_iter()
                .map(|(score, slot)| (score, file.keys[slot].clone()))
                .collect()
        } else {
            Vec::new()
        };
        // Delta entries (small) scanned serially. The best `take` of base
        // and delta together are among the base's best `take` and the delta.
        let mut add = |key: &str, slot: &DeltaSlot, passes: &dyn Fn(&str) -> bool| {
            let model = probe
                .model
                .is_none_or(|model| slot.model.as_deref() == Some(model));
            let comparable = slot.norm != 0.0 && slot.values.len() == probe.values.len();
            if model && comparable && passes(key) {
                let dot = crate::dot::dot(&probe.values, &slot.values, |v| v);
                let score = probe.score(dot as f64, slot.scale, slot.norm);
                candidates.push((score, key.to_string()));
            }
        };
        for (key, slot) in extras {
            if !self.delta.rows.contains(key) {
                add(key, slot, &in_file);
            }
        }
        for (key, row) in self.delta.rows.iter() {
            if let Some(slot) = &row.vector {
                add(key, slot, &written);
            }
        }
        candidates
            .sort_by(|a, b| crate::topk::score_descending(a.0, b.0).then_with(|| a.1.cmp(&b.1)));
        candidates.truncate(probe.take);
        candidates
    }
}

/// A query quantized like the rows it is compared with, and what is asked of
/// them.
struct Probe<'a> {
    values: Vec<i8>,
    scale: f64,
    norm: f64,
    take: usize,
    model: Option<&'a str>,
}

impl<'a> Probe<'a> {
    /// `None` for a query without a direction, which is near nothing.
    fn new(query: &[f64], take: usize, model: Option<&'a str>) -> Option<Self> {
        let slot = quantize(query, None);
        (slot.norm != 0.0).then_some(Self {
            values: slot.values,
            scale: slot.scale,
            norm: slot.norm,
            take,
            model,
        })
    }

    fn score(&self, dot: f64, scale: f64, norm: f64) -> f64 {
        dot * self.scale * scale / (self.norm * norm)
    }
}

impl VectorSidecar {
    /// The best of the base slots `slots` as (approx_score, slot), best
    /// first, ties broken by key.
    fn scan_base(
        &self,
        probe: &Probe<'_>,
        slots: impl ParallelIterator<Item = usize>,
        delta: Option<&Parts<Written>>,
        passes: impl Fn(&str) -> bool + Sync,
    ) -> Vec<(f64, usize)> {
        let record = slot_len(self.dim);
        let model_id = probe.model.and_then(|model| self.models.get(model));
        let scored = slots.filter_map(|slot| {
            if delta.is_some_and(|delta| delta.contains(&self.keys[slot])) {
                return None; // shadowed by an incremental write
            }
            if probe.model.is_some() && model_id != Some(&self.model_slots[slot]) {
                return None;
            }
            let base = HEADER_LEN + slot * record;
            let bytes = &self.mmap[base..base + record];
            let scale = f32::from_le_bytes(bytes[0..4].try_into().unwrap()) as f64;
            let norm = f32::from_le_bytes(bytes[4..8].try_into().unwrap()) as f64;
            if norm == 0.0 || !passes(&self.keys[slot]) {
                return None;
            }
            let dot = crate::dot::dot(&probe.values, &bytes[8..], |v| v as i8);
            Some((probe.score(dot as f64, scale, norm), slot))
        });
        crate::topk::best(scored, probe.take, |a, b| {
            crate::topk::score_descending(a.0, b.0)
                .then_with(|| self.keys[a.1].cmp(&self.keys[b.1]))
        })
    }
}
