//! Memory-mapped int8 vector sidecar (storage-model migration step 3).
//!
//! One file per collection, a rebuildable derivative of the redb truth:
//! header (magic, dim, count, collection revision UUID), fixed-width slots of
//! `f32 scale | f32 norm | i8[dim]` in the collection's key order, then a
//! trailer with each slot's key and model name and the rows held apart.
//! The revision is the collection's own, so writes to other collections leave
//! the file current, and a current file opens without reading the collection.
//!
//! The file's slots hold the vectors of the collection's most common length.
//! Rows of any other length are quantized the same way, kept in the trailer
//! and in memory, so a query finds the rows of its own length, as in embedded
//! mode. Empty embeddings are not searchable.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use cognigraph_core::{CogniGraphError, Result};
use memmap2::Mmap;
use rayon::prelude::*;
use uuid::Uuid;

use crate::parts::Parts;

const MAGIC: &[u8; 8] = b"CGVEC3\0\0";
const HEADER_LEN: usize = 8 + 4 + 4 + 16;
/// The trailer's length of a row without a model name.
const NO_MODEL: u32 = u32::MAX;

fn sidecar_err(e: impl std::fmt::Display) -> CogniGraphError {
    CogniGraphError::BackendError(format!("vector sidecar: {e}"))
}

pub(crate) fn sidecar_path(db_path: &Path, database_id: &str, collection: &str) -> PathBuf {
    let identity =
        serde_json::to_string(&(database_id, collection)).expect("string tuple is serializable");
    crate::derivative::derivative_path(db_path, &identity, "vectors")
}

pub(crate) struct VectorSidecar {
    mmap: Mmap,
    /// The collection revision whose rows the file holds.
    revision: Uuid,
    /// The collection revision the file and the delta reflect together; it
    /// moves past `revision` as commits to the collection reach the delta.
    applied: RwLock<Uuid>,
    pub(crate) dim: usize,
    pub(crate) keys: Vec<String>,
    /// Model name of each slot, interned. Four bytes per slot plus the names.
    model_slots: Vec<u32>,
    models: HashMap<String, u32>,
    /// Rows of the same revision whose length differs from `dim`; a delta
    /// entry for the same key shadows them like a base slot.
    extras: Vec<(String, DeltaSlot)>,
    /// Incremental writes since the base file was built: `Some` = new or
    /// changed vector (shadows the base slot for that key), `None` = the
    /// key is no longer searchable (deleted, or embedding removed).
    delta: RwLock<Delta>,
}

type Delta = Parts<Option<Arc<DeltaSlot>>>;

/// A sidecar as it was at one moment, whatever is written to it later.
pub(crate) struct SidecarView {
    file: Arc<VectorSidecar>,
    delta: Delta,
}

pub(crate) struct DeltaSlot {
    model: Option<String>,
    scale: f64,
    norm: f64,
    values: Vec<i8>,
}

/// One stored row, quantized as it is read so a build never holds the
/// collection's full-precision vectors.
pub(crate) struct SidecarEntry {
    pub key: String,
    pub slot: DeltaSlot,
}

impl SidecarEntry {
    pub(crate) fn new(key: String, vector: &[f64], model: Option<&str>) -> Self {
        Self {
            key,
            slot: quantize(vector, model),
        }
    }
}

fn slot_len(dim: usize) -> usize {
    8 + dim
}

/// The scale, norm and int8 values of one vector, as a base slot stores them.
fn quantize(vector: &[f64], model: Option<&str>) -> DeltaSlot {
    let max_abs = vector.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let scale = if max_abs == 0.0 { 1.0 } else { max_abs / 127.0 };
    DeltaSlot {
        model: model.map(str::to_owned),
        scale,
        norm: vector.iter().map(|v| v * v).sum::<f64>().sqrt(),
        values: vector
            .iter()
            .map(|v| (v / scale).round().clamp(-127.0, 127.0) as i8)
            .collect(),
    }
}

/// Split non-empty vectors into those of the most common length (the
/// longer on a tie), which go to the file's slots, and the rest. Returns
/// that length, 0 when there are none.
pub(crate) fn partition(
    entries: Vec<SidecarEntry>,
) -> (usize, Vec<SidecarEntry>, Vec<SidecarEntry>) {
    let mut counts: HashMap<usize, usize> = HashMap::new();
    for entry in &entries {
        *counts.entry(entry.slot.values.len()).or_default() += 1;
    }
    counts.remove(&0);
    let dim = counts
        .into_iter()
        .max_by_key(|&(len, count)| (count, len))
        .map_or(0, |(len, _)| len);
    let (base, extras) = entries
        .into_iter()
        .filter(|entry| !entry.slot.values.is_empty())
        .partition(|entry| entry.slot.values.len() == dim);
    (dim, base, extras)
}

fn write_text(out: &mut impl Write, text: Option<&str>) -> std::io::Result<()> {
    match text {
        Some(text) => {
            let len = u32::try_from(text.len())
                .ok()
                .filter(|len| *len != NO_MODEL)
                .ok_or_else(|| std::io::Error::other("name too long"))?;
            out.write_all(&len.to_le_bytes())?;
            out.write_all(text.as_bytes())
        }
        None => out.write_all(&NO_MODEL.to_le_bytes()),
    }
}

fn i8_bytes(values: &[i8]) -> Vec<u8> {
    values.iter().map(|v| *v as u8).collect()
}

/// Reads the trailer, refusing any length that runs past the file.
struct Trailer<'a> {
    bytes: &'a [u8],
}

impl<'a> Trailer<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        if self.bytes.len() < len {
            return Err(sidecar_err("truncated trailer"));
        }
        let (head, rest) = self.bytes.split_at(len);
        self.bytes = rest;
        Ok(head)
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn text(&mut self) -> Result<Option<String>> {
        let len = self.u32()?;
        if len == NO_MODEL {
            return Ok(None);
        }
        let bytes = self.take(len as usize)?;
        String::from_utf8(bytes.to_vec())
            .map(Some)
            .map_err(sidecar_err)
    }

    fn key(&mut self) -> Result<String> {
        self.text()?.ok_or_else(|| sidecar_err("missing key"))
    }
}

impl VectorSidecar {
    /// Write `base` (all of length `dim`) to the slots in order, then the
    /// trailer, and map the file. `revision` is the collection revision the
    /// rows were read at.
    pub(crate) fn build(
        path: &Path,
        revision: Uuid,
        dim: usize,
        base: Vec<SidecarEntry>,
        extras: Vec<SidecarEntry>,
    ) -> Result<Self> {
        if let Some(entry) = base.iter().find(|entry| entry.slot.values.len() != dim) {
            return Err(CogniGraphError::ValidationError(format!(
                "sidecar slots need one embedding dimension ({dim}); `{}` has {}",
                entry.key,
                entry.slot.values.len()
            )));
        }
        let count = u32::try_from(base.len()).map_err(sidecar_err)?;
        let tmp = path.with_extension("vectors.tmp");
        let write = || -> std::io::Result<()> {
            let mut out = std::io::BufWriter::new(fs::File::create(&tmp)?);
            out.write_all(MAGIC)?;
            out.write_all(&(dim as u32).to_le_bytes())?;
            out.write_all(&count.to_le_bytes())?;
            out.write_all(revision.as_bytes())?;
            for SidecarEntry { slot, .. } in &base {
                out.write_all(&(slot.scale as f32).to_le_bytes())?;
                out.write_all(&(slot.norm as f32).to_le_bytes())?;
                out.write_all(&i8_bytes(&slot.values))?;
            }
            for SidecarEntry { key, slot } in &base {
                write_text(&mut out, Some(key))?;
                write_text(&mut out, slot.model.as_deref())?;
            }
            out.write_all(&(extras.len() as u32).to_le_bytes())?;
            for SidecarEntry { key, slot } in &extras {
                write_text(&mut out, Some(key))?;
                write_text(&mut out, slot.model.as_deref())?;
                out.write_all(&(slot.values.len() as u32).to_le_bytes())?;
                out.write_all(&slot.scale.to_le_bytes())?;
                out.write_all(&slot.norm.to_le_bytes())?;
                out.write_all(&i8_bytes(&slot.values))?;
            }
            out.into_inner().map_err(|e| e.into_error())?.sync_all()
        };
        write().map_err(sidecar_err)?;
        fs::rename(&tmp, path).map_err(sidecar_err)?;
        Self::open(path)
    }

    /// Map an existing file and read its keys, models and extras.
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let file = fs::File::open(path).map_err(sidecar_err)?;
        let mmap = unsafe { Mmap::map(&file) }.map_err(sidecar_err)?;
        if mmap.len() < HEADER_LEN || &mmap[..8] != MAGIC {
            return Err(sidecar_err("bad header"));
        }
        let dim = u32::from_le_bytes(mmap[8..12].try_into().unwrap()) as usize;
        let count = u32::from_le_bytes(mmap[12..16].try_into().unwrap()) as usize;
        let revision = Uuid::from_slice(&mmap[16..32]).map_err(sidecar_err)?;
        let slots_end = count
            .checked_mul(slot_len(dim))
            .and_then(|len| len.checked_add(HEADER_LEN))
            .filter(|end| *end <= mmap.len())
            .ok_or_else(|| sidecar_err("size mismatch"))?;
        let mut trailer = Trailer {
            bytes: &mmap[slots_end..],
        };
        let mut models = HashMap::new();
        let mut model_slots = Vec::with_capacity(count);
        let mut keys = Vec::with_capacity(count);
        for _ in 0..count {
            keys.push(trailer.key()?);
            let id = trailer.text()?.map_or(0, |model| {
                let next = models.len() as u32 + 1;
                *models.entry(model).or_insert(next)
            });
            model_slots.push(id);
        }
        let extra_count = trailer.u32()? as usize;
        let mut extras = Vec::new();
        for _ in 0..extra_count {
            let key = trailer.key()?;
            let model = trailer.text()?;
            let len = trailer.u32()? as usize;
            let scale = trailer.f64()?;
            let norm = trailer.f64()?;
            let values = trailer.take(len)?.iter().map(|v| *v as i8).collect();
            extras.push((
                key,
                DeltaSlot {
                    model,
                    scale,
                    norm,
                    values,
                },
            ));
        }
        if !trailer.bytes.is_empty() {
            return Err(sidecar_err("trailing bytes"));
        }
        Ok(Self {
            mmap,
            revision,
            applied: RwLock::new(revision),
            dim,
            keys,
            model_slots,
            models,
            extras,
            delta: RwLock::default(),
        })
    }

    /// Reuse the file at `path` if it holds the collection at `revision`.
    pub(crate) fn open_if_current(path: &Path, revision: Uuid) -> Option<Self> {
        Self::open(path)
            .ok()
            .filter(|sidecar| sidecar.revision == revision)
    }

    /// The collection revision this sidecar (file and delta) reflects; nil
    /// when a failed delta left it unknown.
    pub(crate) fn applied_revision(&self) -> Uuid {
        self.applied.read().map_or(Uuid::nil(), |applied| *applied)
    }

    /// Record that the sidecar reflects the collection at `revision`.
    pub(crate) fn mark_applied(&self, revision: Uuid) {
        if let Ok(mut applied) = self.applied.write() {
            *applied = revision;
        }
    }

    /// True when the delta has grown enough that a base rebuild pays off.
    pub(crate) fn wants_rebuild(&self) -> bool {
        let delta_len = self.delta.read().map(|d| d.len()).unwrap_or(usize::MAX);
        delta_len > (self.keys.len() / 10).max(64)
    }

    /// Record an incremental write: `vector` = Some(new embedding) or
    /// None (key no longer searchable).
    pub(crate) fn apply_delta(
        &self,
        key: &str,
        vector: Option<&[f64]>,
        model: Option<&str>,
    ) -> Result<()> {
        // Any length is kept; an empty vector is not searchable.
        let slot = vector
            .filter(|vector| !vector.is_empty())
            .map(|vector| Arc::new(quantize(vector, model)));
        self.delta
            .write()
            .map_err(|_| sidecar_err("delta lock poisoned"))?
            .part_mut(key)
            .insert(key.into(), slot);
        Ok(())
    }

    /// The sidecar as it is now.
    pub(crate) fn view(self: &Arc<Self>) -> Result<SidecarView> {
        let delta = self.delta.read();
        Ok(SidecarView {
            file: self.clone(),
            delta: delta
                .map_err(|_| sidecar_err("delta lock poisoned"))?
                .clone(),
        })
    }
}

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
        let written = self.delta.iter().filter_map(|(_, slot)| slot.as_ref());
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
        let query_norm = query.iter().map(|v| v * v).sum::<f64>().sqrt();
        if query_norm == 0.0 {
            return Vec::new();
        }
        let file = &self.file;
        // Nothing is looked up in an empty delta.
        let delta = Some(&self.delta).filter(|delta| delta.len() > 0);
        // Keys are copied for the kept base candidates only. The file holds
        // one length; a query of another searches only the rows in memory.
        let mut candidates: Vec<(f64, String)> = if query.len() == file.dim {
            file.scan_base(query, query_norm, delta, model, &passes, take)
                .into_iter()
                .map(|(score, slot)| (score, file.keys[slot].clone()))
                .collect()
        } else {
            Vec::new()
        };
        // Delta entries (small) scanned serially. The best `take` of base
        // and delta together are among the base's best `take` and the delta.
        let max_abs = query.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let q_scale = if max_abs == 0.0 { 1.0 } else { max_abs / 127.0 };
        let q_values: Vec<i8> = query
            .iter()
            .map(|v| (v / q_scale).round().clamp(-127.0, 127.0) as i8)
            .collect();
        let extras = file
            .extras
            .iter()
            .filter(|(key, _)| !self.delta.contains(key))
            .map(|(key, slot)| (key.as_str(), slot));
        let written = self
            .delta
            .iter()
            .filter_map(|(key, slot)| Some((&**key, slot.as_deref()?)));
        for (key, slot) in extras.chain(written) {
            if model.is_some_and(|model| slot.model.as_deref() != Some(model)) {
                continue;
            }
            if slot.norm == 0.0 || slot.values.len() != q_values.len() || !passes(key) {
                continue;
            }
            let dot = crate::dot::dot(&q_values, &slot.values, |v| v);
            candidates.push((
                dot as f64 * q_scale * slot.scale / (query_norm * slot.norm),
                key.to_string(),
            ));
        }
        candidates
            .sort_by(|a, b| crate::topk::score_descending(a.0, b.0).then_with(|| a.1.cmp(&b.1)));
        candidates.truncate(take);
        candidates
    }
}

impl VectorSidecar {
    /// The best `take` base slots as (approx_score, slot), best first, ties
    /// broken by key.
    fn scan_base(
        &self,
        query: &[f64],
        query_norm: f64,
        delta: Option<&Delta>,
        model: Option<&str>,
        passes: impl Fn(&str) -> bool + Sync,
        take: usize,
    ) -> Vec<(f64, usize)> {
        let max_abs = query.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let q_scale = if max_abs == 0.0 { 1.0 } else { max_abs / 127.0 };
        let q_values: Vec<i8> = query
            .iter()
            .map(|v| (v / q_scale).round().clamp(-127.0, 127.0) as i8)
            .collect();
        let record = slot_len(self.dim);
        let model_id = model.and_then(|model| self.models.get(model));
        let scored = (0..self.keys.len())
            .into_par_iter()
            .with_min_len(crate::topk::split_len(self.keys.len()))
            .filter_map(|slot| {
                if delta.is_some_and(|delta| delta.contains(&self.keys[slot])) {
                    return None; // shadowed by an incremental write
                }
                if model.is_some() && model_id != Some(&self.model_slots[slot]) {
                    return None;
                }
                let base = HEADER_LEN + slot * record;
                let bytes = &self.mmap[base..base + record];
                let scale = f32::from_le_bytes(bytes[0..4].try_into().unwrap()) as f64;
                let norm = f32::from_le_bytes(bytes[4..8].try_into().unwrap()) as f64;
                if norm == 0.0 || !passes(&self.keys[slot]) {
                    return None;
                }
                let dot = crate::dot::dot(&q_values, &bytes[8..], |v| v as i8);
                Some((dot as f64 * q_scale * scale / (query_norm * norm), slot))
            });
        crate::topk::best(scored, take, |a, b| {
            crate::topk::score_descending(a.0, b.0)
                .then_with(|| self.keys[a.1].cmp(&self.keys[b.1]))
        })
    }
}

#[cfg(test)]
#[path = "sidecar_file_tests.rs"]
mod file_tests;

#[cfg(test)]
#[path = "sidecar_partition_tests.rs"]
mod partition_tests;
