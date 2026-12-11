//! Tantivy-backed BM25 text index: a lazily built, in-RAM, rebuildable
//! derivative of the collection (same pattern as the quantized vector
//! index — any write invalidates via the backend's write version). A
//! persistent store keeps a copy beside it for warm starts, written off the
//! search path (see `memory::text_index_save`).

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use cognigraph_core::{CogniGraphError, Result};
use serde_json::Value;
use tantivy::Directory as _;
use tantivy::collector::TopDocs;
use tantivy::directory::{META_LOCK, MmapDirectory, RamDirectory};
use tantivy::query::{BooleanQuery, Occur, Query, TermQuery};
use tantivy::schema::{FAST, Field, IndexRecordOption, STORED, STRING, Schema, TEXT, Value as _};
use tantivy::{
    Index, IndexReader, IndexSettings, ReloadPolicy, Score, SegmentReader, TantivyDocument, Term,
};

/// The index's own field holding each document's position in key order at
/// build. The index is built whole and never written again, so the position
/// orders keys across every segment; equal scores rank by it.
const KEY_RANK: &str = "_key_rank";

fn index_err(e: impl std::fmt::Display) -> CogniGraphError {
    CogniGraphError::BackendError(format!("text index: {e}"))
}

/// Validate Native BM25 fields before schema construction or cache lookup.
/// `_key` and `_key_rank` are reserved for the index's internal document
/// identity and order.
pub fn validate_text_search_fields(fields: &[String]) -> Result<()> {
    let mut seen = HashSet::new();
    for field in fields {
        // The index library asserts on these names instead of returning an
        // error, so they must never reach its schema builder.
        if !tantivy::schema::is_valid_field_name(field) {
            return Err(CogniGraphError::ValidationError(format!(
                "text search field `{field}` must not be empty or start with `-`"
            )));
        }
        if field == "_key" || field == KEY_RANK || !seen.insert(field) {
            return Err(CogniGraphError::ValidationError(format!(
                "text search field `{field}` is reserved or duplicated"
            )));
        }
    }
    Ok(())
}

pub(crate) fn index_identity(
    database_id: Option<&str>,
    collection: &str,
    fields: &[String],
) -> String {
    serde_json::to_string(&(database_id, collection, fields)).expect("string tuple is serializable")
}

pub(crate) struct TextIndex {
    pub(crate) version: String,
    /// The files of an index built in this process, which `save` copies;
    /// none for an index opened from a saved copy.
    ram: Option<RamDirectory>,
    reader: IndexReader,
    key_field: Field,
    text_fields: Vec<Field>,
}

/// The query's terms: lower-cased runs of letters and digits, every
/// occurrence kept.
fn query_tokens(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

fn build_schema(fields: &[String]) -> (Schema, Field, Vec<Field>) {
    let mut schema_builder = Schema::builder();
    let key_field = schema_builder.add_text_field("_key", STRING | STORED);
    schema_builder.add_u64_field(KEY_RANK, FAST);
    let text_fields: Vec<Field> = fields
        .iter()
        .map(|name| schema_builder.add_text_field(name, TEXT))
        .collect();
    (schema_builder.build(), key_field, text_fields)
}

/// A reader over the index as it is now. An index is never written again
/// after its build; the next revision replaces the whole directory. The
/// library's default reader polls the directory and would swap the next
/// revision's files in under a search that still holds this one.
fn frozen_reader(index: &Index) -> tantivy::Result<IndexReader> {
    index
        .reader_builder()
        .reload_policy(ReloadPolicy::Manual)
        .try_into()
}

impl TextIndex {
    /// Open a persistent index directory if its generation stamp matches
    /// the live data (instant warm start after restart).
    pub(crate) fn open_if_current(
        dir: &Path,
        fields: &[String],
        version: &str,
        identity: &str,
    ) -> Option<Self> {
        validate_text_search_fields(fields).ok()?;
        if std::fs::read_to_string(dir.join("IDENTITY")).ok()? != identity {
            return None;
        }
        let stamp = std::fs::read_to_string(dir.join("REVISION")).ok()?;
        if stamp != version {
            return None;
        }
        let index = Index::open_in_dir(dir).ok()?;
        let schema = index.schema();
        if schema != build_schema(fields).0 {
            return None;
        }
        let key_field = schema.get_field("_key").ok()?;
        let text_fields: Vec<Field> = fields
            .iter()
            .map(|name| schema.get_field(name))
            .collect::<std::result::Result<_, _>>()
            .ok()?;
        let reader = frozen_reader(&index).ok()?;
        Some(Self {
            version: version.to_string(),
            ram: None,
            reader,
            key_field,
            text_fields,
        })
    }

    /// Build an index over the given fields of a collection, in RAM. Nothing
    /// is written to disk: a persistent store saves a copy afterwards with
    /// [`TextIndex::save`], off the search path.
    pub(crate) fn build(
        docs: &BTreeMap<String, Value>,
        fields: &[String],
        version: &str,
    ) -> Result<Self> {
        Self::build_from_rows(fields, |add| {
            for (key, doc) in docs {
                add(key, doc)?;
            }
            Ok(version.to_string())
        })
    }

    /// Build from the rows `feed` passes to its argument in key order, one
    /// at a time, so the caller never holds the collection. `feed` returns
    /// the version the rows were read at, which stamps the index.
    pub(crate) fn build_from_rows(
        fields: &[String],
        feed: impl FnOnce(&mut dyn FnMut(&str, &Value) -> Result<()>) -> Result<String>,
    ) -> Result<Self> {
        validate_text_search_fields(fields)?;
        let (schema, key_field, text_fields) = build_schema(fields);
        let rank_field = schema.get_field(KEY_RANK).map_err(index_err)?;
        let ram = RamDirectory::create();
        let index =
            Index::create(ram.clone(), schema, IndexSettings::default()).map_err(index_err)?;
        let mut writer = index.writer(30_000_000).map_err(index_err)?;
        // The writer spreads documents over segments in no fixed order; the
        // rank keeps the key order the rows arrive in.
        let mut rank = 0u64;
        let version = feed(&mut |key, doc| {
            let mut entry = TantivyDocument::default();
            entry.add_text(key_field, key);
            entry.add_u64(rank_field, rank);
            rank += 1;
            let mut any = false;
            for (field, name) in text_fields.iter().zip(fields) {
                if let Some(text) = doc.get(name).and_then(Value::as_str) {
                    entry.add_text(*field, text);
                    any = true;
                }
            }
            if any {
                writer.add_document(entry).map_err(index_err)?;
            }
            Ok(())
        })?;
        writer.commit().map_err(index_err)?;
        drop(writer);
        let reader = frozen_reader(&index).map_err(index_err)?;
        Ok(Self {
            version,
            ram: Some(ram),
            reader,
            key_field,
            text_fields,
        })
    }

    /// Write a complete copy of this index into the empty directory `dir`,
    /// stamped with `identity` and the index's revision, so that
    /// [`TextIndex::open_if_current`] can open it. The stamps are written
    /// last. Returns false, writing nothing, for an index that was itself
    /// opened from a saved copy.
    pub(crate) fn save(&self, dir: &Path, identity: &str) -> Result<bool> {
        let Some(ram) = &self.ram else {
            return Ok(false);
        };
        std::fs::create_dir_all(dir).map_err(index_err)?;
        let target = MmapDirectory::open(dir).map_err(index_err)?;
        ram.persist(&target).map_err(index_err)?;
        // Readers take this lock to load the index. Creating its file here
        // leaves the copy as a build in the directory would, so opening it
        // later writes nothing.
        drop(target.acquire_lock(&META_LOCK).map_err(index_err)?);
        std::fs::write(dir.join("IDENTITY"), identity).map_err(index_err)?;
        std::fs::write(dir.join("REVISION"), &self.version).map_err(index_err)?;
        Ok(true)
    }

    /// The share of the query's term weight known to the index; see
    /// [`cognigraph_core::TextSearchResult::term_coverage`].
    ///
    /// It reads only the term dictionary: one document-frequency lookup per
    /// query term and field, never the documents.
    pub(crate) fn term_coverage(&self, query: &str) -> f64 {
        let searcher = self.reader.searcher();
        let indexed = searcher.num_docs() as f64;
        // BM25's inverse document frequency, as the scorer computes it.
        let idf = |df: f64| (1.0 + (indexed - df + 0.5) / (df + 0.5)).ln();
        let (mut known, mut total) = (0.0, 0.0);
        for token in query_tokens(query) {
            // Most common in any searched field: a known term's lowest weight.
            let df = self
                .text_fields
                .iter()
                .map(|field| {
                    searcher
                        .doc_freq(&Term::from_field_text(*field, &token))
                        .unwrap_or(0)
                })
                .max()
                .unwrap_or(0);
            let weight = idf(df as f64);
            total += weight;
            if df > 0 {
                known += weight;
            }
        }
        if total > 0.0 { known / total } else { 0.0 }
    }

    /// BM25 search: OR of every (field, token) term. Returns
    /// (score, key) best-first, equal scores in key order, also where they
    /// fall across the limit: the collector itself breaks ties by key rank,
    /// not by where the documents landed among the segments.
    pub(crate) fn search(&self, query: &str, limit: usize) -> Result<Vec<(f64, String)>> {
        let tokens = query_tokens(query);
        if tokens.is_empty() {
            return Ok(Vec::new());
        }
        let clauses: Vec<(Occur, Box<dyn Query>)> = self
            .text_fields
            .iter()
            .flat_map(|field| {
                tokens.iter().map(|token| {
                    (
                        Occur::Should,
                        Box::new(TermQuery::new(
                            Term::from_field_text(*field, token),
                            IndexRecordOption::WithFreqs,
                        )) as Box<dyn Query>,
                    )
                })
            })
            .collect();
        let searcher = self.reader.searcher();
        // The collector reserves room for twice the limit in every segment
        // before it looks at a document. A limit above the number of indexed
        // documents cannot return more hits, so it is clamped first.
        let indexed = usize::try_from(searcher.num_docs()).unwrap_or(usize::MAX);
        let limit = limit.min(indexed).max(1);
        let top = searcher
            .search(
                &BooleanQuery::new(clauses),
                &TopDocs::with_limit(limit).tweak_score(|segment: &SegmentReader| {
                    let ranks = segment
                        .fast_fields()
                        .u64(KEY_RANK)
                        .ok()
                        .map(|column| column.first_or_default_col(u64::MAX));
                    move |doc, score: Score| {
                        let rank = ranks.as_ref().map_or(u64::MAX, |r| r.get_val(doc));
                        (score, std::cmp::Reverse(rank))
                    }
                }),
            )
            .map_err(index_err)?;
        let mut hits: Vec<(f64, String)> = top
            .into_iter()
            .filter_map(|((score, _), address)| {
                let doc: TantivyDocument = searcher.doc(address).ok()?;
                let key = doc
                    .get_first(self.key_field)
                    .and_then(|v| v.as_str())
                    .map(str::to_string)?;
                Some((f64::from(score), key))
            })
            .collect();
        hits.sort_by(|a, b| {
            cognigraph_core::scoring::score_descending(a.0, b.0).then_with(|| a.1.cmp(&b.1))
        });
        Ok(hits)
    }
}

#[cfg(test)]
#[path = "text_index_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "text_coverage_tests.rs"]
mod coverage_tests;
