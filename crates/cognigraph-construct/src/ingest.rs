//! Ingestion: chunks → backend, with grounded, evidence-bound fact edges.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use cognigraph_core::{
    BatchOp, CogniGraphError, CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexType,
    PredicateOp, Result,
};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::evidence::{canonical_chunks, canonical_text};
use crate::grounding::{
    GroundedFact, GroundingPlan, GroundingRevision, MentionMatcher, PreparedText, SEMANTICS_REV,
    VetoRule, relation_semantics_signals, sentence_bounds,
};
use crate::types::{Chunk, EntityDef, SpaceType};

mod scope;
pub use scope::ConstructionScope;
use scope::{add_endpoints, entity_end, fact_owner, mention_doc, mention_owners};

/// Advisory review verdicts about grounded facts, keyed by the fact's own key.
///
/// Deliberately a SIDECAR, never fields on the fact edge:
/// M26 attests that the fact projection
/// is byte-for-byte what the governed configuration produces, and this detector
/// is a heuristic that is expected to keep improving. Folding it into the
/// attested record would make every detector revision invalidate previously
/// signed artifacts. Same reasoning that quarantines `side_views`: a review aid
/// is not a governed fact.
///
/// Only SUSPECT facts get a row — the collection is the review queue. Rows are
/// written in the same atomic batch as the facts they describe, so for a space
/// that has been ingested, "no row" means "analyzed and clean", never "not yet
/// analyzed".
pub const FACT_SEMANTICS_COLLECTION: &str = "fact_semantics";

/// The index each occurrence collection is read through: a chunk's rows are
/// the rows with its space and its raw chunk id. Declared by ingest itself, so
/// a store gets it the first time it is ingested into.
pub const OCCURRENCE_INDEX: &str = "space_evidence_chunk";

const OCCURRENCE_COLLECTIONS: [&str; 3] = ["mentions", "facts", FACT_SEMANTICS_COLLECTION];

// The native product has one writer process. Within it, ingests of one space
// are serialized: the read-current-occurrences -> atomic replacement sequence
// of a chunk must not interleave with another revision of the same chunk, or
// both could read the same predecessor and leave one revision's occurrence
// edges behind. Rows are keyed by space, so ingests of different spaces
// share nothing but the global `entities`; the lock is per sanitized space id
// (chunk keys use it, so spaces whose ids sanitize alike share one), and only
// the entity check and the batch commit are serialized across spaces.
static SPACE_LOCKS: std::sync::LazyLock<
    std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
> = std::sync::LazyLock::new(Default::default);

// Entities are shared by every space and inserted when absent; two spaces
// inserting the same new entity at once would make one batch fail. The
// existence check and the commit run under this lock, after everything else
// is prepared.
static ENTITY_COMMIT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The lock of one space, created on first use. Locks no task holds or waits
/// for are dropped as new ones are made, so the map stays as large as the
/// number of spaces being ingested at once.
fn space_lock(space_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut locks = SPACE_LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    locks.retain(|_, lock| Arc::strong_count(lock) > 1);
    locks
        .entry(sanitize(space_id))
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

fn occurrence_index() -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: vec!["space_id".into(), "evidence_chunk_id".into()],
        unique: false,
        sparse: false,
        name: Some(OCCURRENCE_INDEX.into()),
    }
}

/// The rows of `collection` that one chunk of one space produced.
async fn chunk_rows(
    backend: &dyn GraphBackend,
    collection: &str,
    space_id: &str,
    chunk_id: &str,
) -> Result<Vec<serde_json::Value>> {
    let predicates = [
        FieldPredicate {
            path: vec!["space_id".into()],
            op: PredicateOp::Eq,
            value: json!(space_id),
        },
        FieldPredicate {
            path: vec!["evidence_chunk_id".into()],
            op: PredicateOp::Eq,
            value: json!(chunk_id),
        },
    ];
    backend
        .list_documents_filtered(collection, &predicates, None, None, None)
        .await
}

/// Ingest chunks for one space: chunk documents, global entities,
/// MENTIONS edges, and grounded semantic fact occurrences — each occurrence
/// carrying its space, evidence chunk, and trigger phrase (provenance
/// intrinsic). The same canonical triple grounded in different chunks or
/// spaces is stored as a distinct edge occurrence.
///
/// Re-ingesting a chunk is an atomic replacement: its stored text, mentions,
/// and narrative fact occurrences change together. Facts grounded by other
/// chunks are independent edges and remain intact. Construction therefore
/// requires a backend that explicitly provides atomic batches.
/// Chunk text is normalized to NFC before grounding, content hashing, and
/// occurrence-key generation. Evidence byte spans index that stored text.
/// `vetoes` (from accepted relation_blocker neurons, see
/// `effective_vetoes`) suppress grounding per chunk; pass `&[]` when no
/// blockers are in play. Returns the number of grounded fact edges created.
pub async fn ingest_chunks(
    backend: &dyn GraphBackend,
    space_id: &str,
    config: &SpaceType,
    chunks: &[Chunk],
    vetoes: &[VetoRule],
) -> Result<usize> {
    let plan = GroundingPlan::new(GroundingRevision::default(), config, vetoes);
    ingest_chunks_grounded_by(backend, space_id, config, chunks, &|chunk| {
        plan.ground(&chunk.id, &PreparedText::new(&chunk.text))
    })
    .await
}

/// The mode-independent half of ingestion: reconciliation, entity and
/// mention upserts, fact and semantics-sidecar writes, one atomic batch.
/// `grounder` supplies the facts for a chunk. This entry point reconciles as
/// rule grounding ([`ConstructionScope::Rules`]); directed construction uses
/// [`ingest_chunks_grounded_within`] with its own scope.
/// The callback receives NFC chunk text. Its spans must refer to those bytes;
/// precomputed spans into a different representation are rejected before the batch.
pub async fn ingest_chunks_grounded_by(
    backend: &dyn GraphBackend,
    space_id: &str,
    config: &SpaceType,
    chunks: &[Chunk],
    grounder: &(dyn Fn(&Chunk) -> Vec<GroundedFact> + Sync),
) -> Result<usize> {
    ingest_chunks_grounded_within(
        backend,
        space_id,
        config,
        chunks,
        &ConstructionScope::Rules,
        grounder,
    )
    .await
}

/// [`ingest_chunks_grounded_by`] for one construction scope. Everything
/// downstream of `grounder` (occurrence keys, evidence offsets, the atomic
/// batch) is identical for every construction; only what is replaced differs.
///
/// While a chunk's stored text is unchanged, the run deletes the facts
/// `scope` owns and leaves the others (and their semantics rows) standing; a
/// grounded fact whose occurrence key another construction already holds is
/// left as it is and not counted. A mention is owned by the constructions
/// that wrote it: the run keeps its own ownership of the mentions it would
/// write now and of the entities its kept facts name, and deletes a mention
/// no construction owns any more. When the text changed (or was stored
/// without a content hash), every occurrence of the chunk is deleted first,
/// because the stored evidence spans index the old text.
pub async fn ingest_chunks_grounded_within(
    backend: &dyn GraphBackend,
    space_id: &str,
    config: &SpaceType,
    chunks: &[Chunk],
    scope: &ConstructionScope,
    grounder: &(dyn Fn(&Chunk) -> Vec<GroundedFact> + Sync),
) -> Result<usize> {
    if !backend.supports_atomic_batches() {
        return Err(CogniGraphError::BackendError(format!(
            "construction ingestion requires atomic batch support; backend `{}` does not provide it",
            backend.backend_name()
        )));
    }
    if sanitize(space_id).is_empty() {
        return Err(CogniGraphError::ValidationError(
            "space_id must contain at least one ASCII letter or digit".into(),
        ));
    }

    let canonical = canonical_chunks(chunks);
    let chunks = canonical.as_ref();
    let mut chunk_by_key = BTreeMap::new();
    for chunk in chunks {
        if sanitize(&chunk.id).is_empty() {
            return Err(CogniGraphError::ValidationError(format!(
                "chunk id `{}` must contain at least one ASCII letter or digit",
                chunk.id
            )));
        }
        let key = chunk_key(space_id, &chunk.id);
        if chunk_by_key.insert(key.clone(), chunk).is_some() {
            return Err(CogniGraphError::ValidationError(format!(
                "duplicate or colliding chunk id in space `{space_id}`: `{}` maps to `{key}`",
                chunk.id
            )));
        }
    }

    let mut entities_by_key = BTreeMap::new();
    for entity in &config.entities {
        let key = entity_key(&entity.name);
        if key.is_empty() {
            return Err(CogniGraphError::ValidationError(format!(
                "entity name `{}` must contain at least one ASCII letter or digit",
                entity.name
            )));
        }
        if let Some(existing) = entities_by_key.insert(key.clone(), entity)
            && (existing.name != entity.name || existing.entity_type != entity.entity_type)
        {
            return Err(CogniGraphError::ValidationError(format!(
                "distinct entity definitions `{}` ({}) and `{}` ({}) map to the same key `{key}`",
                existing.name, existing.entity_type, entity.name, entity.entity_type
            )));
        }
    }

    // A fact edge addresses its endpoints as `entities/<key>`; a rule whose
    // endpoint is not a declared entity would write an edge to a vertex that
    // does not exist (materialization refuses the same configuration).
    for rule in &config.relation_rules {
        for endpoint in [&rule.source, &rule.target] {
            let key = entity_key(endpoint);
            if key.is_empty() {
                return Err(CogniGraphError::ValidationError(format!(
                    "relation rule `{} --{}--> {}` endpoint `{endpoint}` must contain at least one ASCII letter or digit",
                    rule.source, rule.relation, rule.target
                )));
            }
            if !entities_by_key.contains_key(&key) {
                return Err(CogniGraphError::ValidationError(format!(
                    "relation rule `{} --{}--> {}` names `{endpoint}`, which is not a declared entity",
                    rule.source, rule.relation, rule.target
                )));
            }
        }
    }

    // Hold this through the snapshot reads and the replacement transaction.
    // Unsupported backends and malformed requests fail before entering the
    // critical section or creating collections.
    let space_lock = space_lock(space_id);
    let _space_guard = space_lock.lock().await;

    backend
        .ensure_collection("chunks", CollectionType::Document)
        .await?;
    backend
        .ensure_collection("entities", CollectionType::Document)
        .await?;
    backend
        .ensure_collection("mentions", CollectionType::Edge)
        .await?;
    backend
        .ensure_collection("facts", CollectionType::Edge)
        .await?;
    backend
        .ensure_collection(FACT_SEMANTICS_COLLECTION, CollectionType::Document)
        .await?;
    for collection in OCCURRENCE_COLLECTIONS {
        backend
            .ensure_index(collection, &occurrence_index())
            .await?;
    }

    // A readable sanitized key is not collision-free. New occurrence-v1
    // chunks carry both raw identifiers, so validate the stored identity
    // before a Replace. Older chunks did not retain chunk_id and cannot be
    // distinguished safely from a colliding id; fail closed and require a
    // derived-construction rebuild instead of guessing.
    let mut stored_hashes = HashMap::new();
    for (key, chunk) in &chunk_by_key {
        let Some(stored) = backend.get_document("chunks", key).await? else {
            continue;
        };
        let stored_space = stored.get("space_id").and_then(serde_json::Value::as_str);
        let stored_chunk = stored.get("chunk_id").and_then(serde_json::Value::as_str);
        if stored_space != Some(space_id) || stored_chunk != Some(chunk.id.as_str()) {
            let found = match (stored_space, stored_chunk) {
                (Some(found_space), Some(found_chunk)) => {
                    format!("space `{found_space}`, chunk `{found_chunk}`")
                }
                _ => "a legacy chunk without complete raw identity".into(),
            };
            return Err(CogniGraphError::ValidationError(format!(
                "chunk key collision at `{key}`: requested space `{space_id}`, chunk `{}` but found {found}; rebuild legacy chunks/mentions/facts before re-ingesting",
                chunk.id
            )));
        }
        let hash = stored
            .get("content_hash")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        stored_hashes.insert(key.clone(), hash);
    }

    // Select the current occurrence rows of each chunk before constructing
    // one all-or-nothing replacement batch: by space and raw chunk id, through
    // the occurrence index, so another space's rows are never read. Legacy
    // upserted edges carry the same provenance fields and are selected too,
    // so the first revision under this model cleans them up.
    let mut ops = Vec::new();
    let mention_matcher = MentionMatcher::new(&config.entities);
    let mut grounded_edges = 0usize;
    let mut new_fact_keys = HashSet::new();
    for (chunk_key, chunk) in chunk_by_key {
        let hash = content_hash(&chunk.text);
        let unchanged = stored_hashes
            .get(&chunk_key)
            .is_some_and(|stored| stored.as_deref() == Some(hash.as_str()));
        let mut kept_facts = HashSet::new();
        let mut kept_endpoints = HashSet::new();
        for row in chunk_rows(backend, "facts", space_id, &chunk.id).await? {
            if unchanged && !scope.owns_fact(&row) {
                kept_facts.insert(stored_key("facts", &row)?.to_string());
                if fact_owner(&row) == scope.name() {
                    add_endpoints(&row, &mut kept_endpoints);
                }
            } else {
                ops.push(delete_stored("facts", &row)?);
            }
        }
        for row in chunk_rows(backend, FACT_SEMANTICS_COLLECTION, space_id, &chunk.id).await? {
            let fact = row
                .get("fact_key")
                .or_else(|| row.get("_key"))
                .and_then(serde_json::Value::as_str);
            if !(unchanged && fact.is_some_and(|fact| kept_facts.contains(fact))) {
                ops.push(delete_stored(FACT_SEMANTICS_COLLECTION, &row)?);
            }
        }

        let mut wanted = BTreeMap::new();
        for entity in mention_matcher.mentioned(&PreparedText::new(&chunk.text)) {
            let entity_key = entity_key(&entity.name);
            let key = occurrence_key("mention", &[space_id, &chunk.id, &entity_key]);
            wanted.insert(key, entity_key);
        }
        for row in chunk_rows(backend, "mentions", space_id, &chunk.id).await? {
            if !unchanged {
                ops.push(delete_stored("mentions", &row)?);
                continue;
            }
            let key = stored_key("mentions", &row)?.to_string();
            let entity = entity_end(&row, "_to").map(str::to_string);
            let before = mention_owners(&row);
            let mut owners = before.clone();
            owners.remove(scope.name());
            if wanted.remove(&key).is_some()
                || entity.as_ref().is_some_and(|e| kept_endpoints.contains(e))
            {
                owners.insert(scope.name().to_string());
            }
            match entity {
                Some(entity) if !owners.is_empty() => {
                    if owners != before {
                        ops.push(BatchOp::Replace {
                            collection: "mentions".into(),
                            key: key.clone(),
                            doc: mention_doc(
                                &key, &chunk_key, &entity, space_id, &chunk.id, &owners,
                            ),
                        });
                    }
                }
                _ => ops.push(delete_stored("mentions", &row)?),
            }
        }

        let chunk_doc = json!({
            "_key": chunk_key,
            "space_id": space_id,
            "chunk_id": chunk.id,
            "title": chunk.title,
            "text": chunk.text,
            "content_hash": hash,
            "construction_schema": "occurrence-v1",
        });
        if stored_hashes.contains_key(&chunk_key) {
            ops.push(BatchOp::Replace {
                collection: "chunks".into(),
                key: chunk_key.clone(),
                doc: chunk_doc,
            });
        } else {
            ops.push(BatchOp::Insert {
                collection: "chunks".into(),
                doc: chunk_doc,
            });
        }

        let owner = std::collections::BTreeSet::from([scope.name().to_string()]);
        for (key, entity_key) in wanted {
            ops.push(BatchOp::Insert {
                collection: "mentions".into(),
                doc: mention_doc(&key, &chunk_key, &entity_key, space_id, &chunk.id, &owner),
            });
        }

        for mut grounded in grounder(chunk) {
            // Native stamps strings as NFC. Derive and validate evidence in
            // that representation before hashing offsets into occurrence keys.
            grounded.trigger = canonical_text(&grounded.trigger).into_owned();
            let (start, end) = grounded.trigger_span;
            if grounded.chunk_id != chunk.id
                || start >= end
                || chunk
                    .text
                    .get(start..end)
                    .is_none_or(|text| text.to_lowercase() != grounded.trigger.to_lowercase())
            {
                return Err(CogniGraphError::ValidationError(format!(
                    "invalid evidence span for chunk `{}`: trigger must match a non-empty UTF-8 range in canonical NFC text",
                    chunk.id
                )));
            }
            let source_key = entity_key(&grounded.fact.source);
            let target_key = entity_key(&grounded.fact.target);
            let key = occurrence_key(
                "fact",
                &[
                    space_id,
                    &chunk.id,
                    &source_key,
                    &grounded.fact.relation,
                    &target_key,
                    &grounded.trigger_span.0.to_string(),
                    &grounded.trigger_span.1.to_string(),
                ],
            );
            if !new_fact_keys.insert(key.clone()) || kept_facts.contains(&key) {
                continue;
            }
            // Advisory review verdict, written alongside the fact but into the
            // quarantined sidecar — never onto the attested fact record.
            let (sentence_start, sentence_end) =
                sentence_bounds(&chunk.text, grounded.trigger_span.0);
            let signals = relation_semantics_signals(
                &grounded.fact.source,
                &grounded.fact.relation,
                &grounded.fact.target,
                &config.entities,
                &chunk.text[sentence_start..sentence_end],
            );
            if !signals.is_empty() {
                ops.push(BatchOp::Insert {
                    collection: FACT_SEMANTICS_COLLECTION.into(),
                    doc: json!({
                        "_key": key,
                        "fact_key": key,
                        "space_id": space_id,
                        "evidence_chunk_id": grounded.chunk_id,
                        "suspect": true,
                        "signals": signals,
                        "detector_rev": SEMANTICS_REV,
                    }),
                });
            }
            ops.push(BatchOp::Insert {
                collection: "facts".into(),
                doc: json!({
                    "_key": key,
                    "_from": format!("entities/{source_key}"),
                    "_to": format!("entities/{target_key}"),
                    "relation_type": grounded.fact.relation,
                    "space_id": space_id,
                    "evidence_chunk_id": grounded.chunk_id,
                    "trigger": grounded.trigger,
                    "trigger_start": grounded.trigger_span.0,
                    "trigger_end": grounded.trigger_span.1,
                    "construction_schema": "occurrence-v1",
                    // Evidence channel:
                    // narrative facts carry chunk evidence; mechanically
                    // imported facts write "structured". Absent = narrative.
                    "provenance": "narrative",
                    // Review attribution, stamped at construction time. The
                    // fact → rule → reviewer chain is a stored link.
                    "neuron_id": grounded.licensed_by_neuron,
                    "reviewed_by": grounded.reviewed_by,
                }),
            });
            grounded_edges += 1;
        }
    }

    // Everything above read only this space's rows. The entities are shared:
    // check and insert them, and commit, under the one cross-space lock.
    let _commit_guard = ENTITY_COMMIT.lock().await;
    let mut batch = entity_ops(backend, entities_by_key).await?;
    batch.extend(ops);
    backend.execute_batch(batch).await?;
    Ok(grounded_edges)
}

/// Inserts for the configured entities not stored yet. Global entities retain
/// first-definition-wins aliases, but canonical name/type identity must agree
/// across spaces; a sanitized-key collision is an error rather than a silent
/// semantic merge.
async fn entity_ops(
    backend: &dyn GraphBackend,
    entities_by_key: BTreeMap<String, &EntityDef>,
) -> Result<Vec<BatchOp>> {
    let mut ops = Vec::new();
    for (key, entity) in entities_by_key {
        match backend.get_document("entities", &key).await? {
            Some(stored)
                if stored.get("name").and_then(serde_json::Value::as_str)
                    != Some(entity.name.as_str())
                    || stored
                        .get("entity_type")
                        .and_then(serde_json::Value::as_str)
                        != Some(entity.entity_type.as_str()) =>
            {
                return Err(CogniGraphError::ValidationError(format!(
                    "entity key collision at `{key}`: stored identity does not match `{}` ({})",
                    entity.name, entity.entity_type
                )));
            }
            Some(_) => {}
            None => ops.push(BatchOp::Insert {
                collection: "entities".into(),
                doc: json!({
                    "_key": key,
                    "name": entity.name,
                    "entity_type": entity.entity_type,
                    "aliases": entity.aliases,
                }),
            }),
        }
    }
    Ok(ops)
}

fn stored_key<'a>(collection: &str, value: &'a serde_json::Value) -> Result<&'a str> {
    value.get("_key").and_then(|v| v.as_str()).ok_or_else(|| {
        CogniGraphError::ValidationError(format!(
            "stored {collection} occurrence is missing a string `_key`"
        ))
    })
}

fn delete_stored(collection: &str, value: &serde_json::Value) -> Result<BatchOp> {
    Ok(BatchOp::Delete {
        collection: collection.into(),
        key: stored_key(collection, value)?.into(),
    })
}

pub(crate) fn occurrence_key(kind: &str, parts: &[&str]) -> String {
    let mut digest = Sha256::new();
    digest.update(kind.as_bytes());
    for part in parts {
        digest.update([0]);
        digest.update(part.as_bytes());
    }
    format!("{kind}-{}", hex_digest(digest.finalize()))
}

pub(crate) fn content_hash(text: &str) -> String {
    format!("sha256:{}", hex_digest(Sha256::digest(text.as_bytes())))
}

fn hex_digest(bytes: impl AsRef<[u8]>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes = bytes.as_ref();
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(HEX[usize::from(byte >> 4)] as char);
        encoded.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    encoded
}

pub fn entity_key(name: &str) -> String {
    sanitize(name)
}

/// Whether two entity names are one identity: equal after Unicode lowercasing,
/// trimming and collapsing whitespace runs. Names that share an
/// [`entity_key`] but differ otherwise (`C++` and `C#`, `5%` and `$5`,
/// `Alpha-1` and `Alpha 1`) are different entities.
pub(crate) fn same_entity_name(left: &str, right: &str) -> bool {
    let fold = |name: &str| {
        name.split_whitespace()
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
            .join(" ")
    };
    fold(left) == fold(right)
}

/// The `chunks` collection key for a space's chunk — the reverse lookup
/// from a fact edge's `evidence_chunk_id` back to the stored chunk text
/// (used by the evidence-augmented answer trace).
pub fn chunk_key(space_id: &str, chunk_id: &str) -> String {
    format!("{}-{}", sanitize(space_id), sanitize(chunk_id))
}

pub(crate) fn sanitize(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}
