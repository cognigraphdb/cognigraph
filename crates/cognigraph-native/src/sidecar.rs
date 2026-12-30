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
use uuid::Uuid;

use crate::parts::Parts;

mod filter_sets;
mod scan;

use filter_sets::FilterSets;

pub(crate) use filter_sets::{FilterSet, Nearest, set_name};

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
    delta: RwLock<Delta>,
    /// What earlier searches found out about filters.
    filter_sets: FilterSets,
}

/// Incremental writes since the base file was built.
#[derive(Clone, Default)]
struct Delta {
    rows: Parts<Written>,
    /// How many writes there were.
    writes: u64,
}

impl Delta {
    fn write(&mut self, key: &str, vector: Option<Arc<DeltaSlot>>) {
        self.writes += 1;
        let number = self.writes;
        let written = Written { number, vector };
        self.rows.part_mut(key).insert(key.into(), written);
    }
}

/// The last write of one row.
#[derive(Clone)]
struct Written {
    /// Which of the writes it was.
    number: u64,
    /// The new or changed vector, which shadows the base slot for that key,
    /// or `None` when the key is no longer searchable (deleted, or embedding
    /// removed).
    vector: Option<Arc<DeltaSlot>>,
}

/// A sidecar as it was at one moment, whatever is written to it later.
pub(crate) struct SidecarView {
    file: Arc<VectorSidecar>,
    delta: Delta,
}

#[derive(Clone)]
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
        // Rows are looked up by key and numbered in 32 bits.
        let ordered = keys.is_sorted_by(|a, b| a < b) && extras.is_sorted_by(|a, b| a.0 < b.0);
        if !ordered || u32::try_from(keys.len() + extras.len()).is_err() {
            return Err(sidecar_err("rows out of order"));
        }
        Ok(Self {
            mmap,
            revision,
            applied: RwLock::new(revision),
            filter_sets: FilterSets::new(keys.len() + extras.len()),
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
        let delta_len = self.delta.read().map_or(usize::MAX, |d| d.rows.len());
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
        let vector = vector
            .filter(|vector| !vector.is_empty())
            .map(|vector| Arc::new(quantize(vector, model)));
        let mut delta = self
            .delta
            .write()
            .map_err(|_| sidecar_err("delta lock poisoned"))?;
        delta.write(key, vector);
        Ok(())
    }

    /// Record a write of a row whose vector it did not change: what the file
    /// or an earlier write has of it, under the `model` the row names now.
    pub(crate) fn keep_row(&self, key: &str, model: Option<&str>) -> Result<()> {
        let mut delta = self
            .delta
            .write()
            .map_err(|_| sidecar_err("delta lock poisoned"))?;
        let vector = match delta.rows.get(key) {
            Some(Written { vector, .. }) => vector.clone(),
            None => self.row(key).map(|row| Arc::new(self.slot(row as usize))),
        };
        let vector = vector.map(|mut slot| {
            if slot.model.as_deref() != model {
                Arc::make_mut(&mut slot).model = model.map(str::to_owned);
            }
            slot
        });
        delta.write(key, vector);
        Ok(())
    }

    /// What the file has of its row `number`.
    fn slot(&self, number: usize) -> DeltaSlot {
        if let Some(extra) = number.checked_sub(self.keys.len()) {
            return self.extras[extra].1.clone();
        }
        let start = HEADER_LEN + number * slot_len(self.dim);
        let bytes = &self.mmap[start..start + slot_len(self.dim)];
        let float = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()).into();
        let id = self.model_slots[number];
        let model = self.models.iter().find(|(_, model)| **model == id);
        DeltaSlot {
            model: model.map(|(name, _)| name.clone()),
            scale: float(0),
            norm: float(4),
            values: bytes[8..].iter().map(|value| *value as i8).collect(),
        }
    }

    /// The number of the file's row with this key: the slots in order, then
    /// the rows held apart.
    fn row(&self, key: &str) -> Option<u32> {
        let slot = self.keys.binary_search_by(|row| row.as_str().cmp(key));
        let row = slot.ok().or_else(|| {
            let extra = self.extras.binary_search_by(|row| row.0.as_str().cmp(key));
            Some(self.keys.len() + extra.ok()?)
        })?;
        Some(row as u32)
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

#[cfg(test)]
#[path = "sidecar_file_tests.rs"]
mod file_tests;

#[cfg(test)]
#[path = "sidecar_partition_tests.rs"]
mod partition_tests;
