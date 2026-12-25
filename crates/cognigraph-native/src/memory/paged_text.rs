//! BM25 search over a paged store. The index is built from one snapshot of
//! the store and stamped with that snapshot's revision; the documents of its
//! hits are read from one snapshot at the same revision, so each document is
//! the version its score was computed from.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use cognigraph_core::{Result, SearchHit, TextSearchResult};
use serde_json::Value;

use crate::row_form::Form;
use crate::storage_snapshot::StoreSnapshot;
use crate::text_index::TextIndex;

use super::NativeBackend;

impl NativeBackend {
    pub(super) fn text_search_paged(
        &self,
        collection_name: &str,
        query: &str,
        fields: &[String],
        limit: usize,
    ) -> Result<TextSearchResult> {
        let store = self.require_store()?;
        let cache_key =
            crate::text_index::index_identity(Some(store.database_id()), collection_name, fields);
        let db_path = self.db_path.as_ref().expect("paged backend has a path");
        let dir = crate::derivative::derivative_path(db_path, &cache_key, "tantivy");
        let published_revision = || -> Result<String> {
            let snapshot = self.published_collection(collection_name)?;
            Ok(snapshot.collection_revision(collection_name)?.to_string())
        };
        for _ in 0..super::derived::UNLOCKED_BUILD_ATTEMPTS {
            let version = published_revision()?;
            #[cfg(test)]
            self.pause_paged_test(super::paged_tests::PausePoint::TextRevision);
            // The revision read above may predate a write whose index another
            // search has since built; inside the build gate the revision is
            // read again, and a build stamps its index with the revision of
            // the snapshot it scanned, so the stamp never names older data.
            let index = self.current_text_index(
                &cache_key,
                &version,
                fields,
                Some(&dir),
                published_revision,
                || {
                    TextIndex::build_from_rows(fields, |add| {
                        let rows = self.published_collection(collection_name)?;
                        self.add_stored_texts(add, &rows, collection_name)?;
                        Ok(rows.collection_revision(collection_name)?.to_string())
                    })
                },
            )?;
            let scored = index.search(query, limit)?;
            #[cfg(test)]
            self.pause_paged_test(super::paged_tests::PausePoint::TextScored);
            // A write committed since the index was built would hand a hit
            // its new text under the old text's score: the search starts
            // again from the index of the newer revision.
            let snapshot = self.published_collection(collection_name)?;
            if snapshot.collection_revision(collection_name)?.to_string() == index.version {
                #[cfg(test)]
                self.pause_paged_test(super::paged_tests::PausePoint::TextRead);
                return self.text_hits(&index, &snapshot, collection_name, query, scored, limit);
            }
        }
        // Writes to the collection kept landing between the index and the
        // reads: build from one snapshot and read the hits from it, inside
        // the gate, so the search always finishes.
        let mut evicted = None;
        let result = self.text_index_gates.exclusive(&cache_key, || {
            let snapshot = self.published_collection(collection_name)?;
            let version = snapshot.collection_revision(collection_name)?.to_string();
            let index = match self.cached_text_index(&cache_key, &version)? {
                Some(index) => index,
                None => {
                    self.text_index_builds.fetch_add(1, Ordering::Relaxed);
                    let index = Arc::new(TextIndex::build_from_rows(fields, |add| {
                        self.add_stored_texts(add, &snapshot, collection_name)?;
                        Ok(version.clone())
                    })?);
                    evicted = self.insert_text_index(&cache_key, index.clone())?;
                    self.save_text_index(&cache_key, &index, Some(&dir));
                    index
                }
            };
            let scored = index.search(query, limit)?;
            self.text_hits(&index, &snapshot, collection_name, query, scored, limit)
        });
        self.retire_text_index(evicted);
        result
    }

    /// Hands every document of `rows` to a text index that is being built.
    fn add_stored_texts(
        &self,
        add: &mut dyn FnMut(&str, &Value) -> Result<()>,
        rows: &StoreSnapshot<'_>,
        collection_name: &str,
    ) -> Result<()> {
        rows.for_each_document(collection_name, Form::Read, |key, doc| {
            add(&key, &doc)?;
            #[cfg(test)]
            self.pause_paged_test(super::paged_tests::PausePoint::TextBuildRow);
            Ok(())
        })
    }

    /// The documents of `scored` as `snapshot` holds them, which is the
    /// revision `index` was built for. A row that exists and cannot be read
    /// fails the search.
    fn text_hits(
        &self,
        index: &TextIndex,
        snapshot: &StoreSnapshot<'_>,
        collection_name: &str,
        query: &str,
        scored: Vec<(f64, String)>,
        limit: usize,
    ) -> Result<TextSearchResult> {
        let mut hits = Vec::new();
        for (score, key) in scored {
            if hits.len() == limit {
                break;
            }
            if let Some((document, _)) = snapshot.read_document(collection_name, &key)? {
                hits.push(SearchHit {
                    document,
                    score,
                    source: Some("text".into()),
                });
            }
        }
        Ok(TextSearchResult {
            hits,
            term_coverage: Some(index.term_coverage(query)),
        })
    }
}
