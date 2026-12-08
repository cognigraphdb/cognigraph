//! Directed construction (D12): taxonomy in, evidence-bound facts out,
//! through the same gates.
//!
//! The classic pipeline extracts recurring corpus knowledge: rules are
//! instance-anchored to entities a draft saw, which is the right shape for
//! "this drug treats this condition" and the wrong shape for "does THIS
//! contract contain an exclusivity grant". Directed construction covers the
//! second kind of question: the caller supplies a fixed relation taxonomy,
//! an LLM proposes per-document facts constrained to it, and every proposal
//! must then survive deterministic gates before anything is written —
//! the model nominates, the gates decide.
//!
//! Gates, in order, each rejection recorded as a skip:
//! 1. the relation is in the taxonomy (a hallucinated relation never lands);
//! 2. the cited chunk is in the submitted corpus;
//! 3. the evidence is a verbatim quote of that chunk (whitespace-tolerant,
//!    case-insensitive — offsets are recovered into canonical NFC chunk text);
//! 4. source and target occur with Unicode word boundaries in the evidence window (the
//!    sentence containing the quote, extended to the quote's end);
//! 5. at least one of the relation's `require_in_sentence` phrases is
//!    present AND affirmed in that window — negated vocabulary does not
//!    license a fact.
//!
//! Survivors become ordinary `GroundedFact`s and flow through the SAME
//! writer as rule grounding (`ingest_chunks_grounded_within`): same
//! occurrence-v1 rows, same atomic reconciliation, same semantics sidecar. A
//! directed fact is distinguishable by its `reviewed_by` attribution
//! (`directed:<model>@directed-policy-v4`), not by a parallel schema, and a
//! run replaces only the directed facts of its own taxonomy's relations on an
//! unchanged chunk.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use cognigraph_core::{CogniGraphError, GraphBackend, Result};
use cognigraph_embeddings::completion::CompletionProvider;

use crate::evidence::{canonical_chunks, canonical_text};
use crate::grounding::{GroundedFact, affirms_phrase, sentence_bounds};
use crate::ingest::{
    ConstructionScope, entity_key, ingest_chunks_grounded_within, same_entity_name,
};
use crate::refusals::{DirectedGate, Refusal};
use crate::types::{Chunk, EntityDef, Fact, SpaceType};

/// The extraction policy revision, stamped into `reviewed_by` attribution.
pub const DIRECTED_POLICY: &str = "directed-policy-v4";

/// One relation the caller wants facts for.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectedRelation {
    /// Relation name facts are written under (e.g. `GRANTS_EXCLUSIVITY`).
    pub relation: String,
    /// Shown to the model verbatim — what the relation means, when to
    /// assert it, when not to.
    pub description: String,
    /// Restraint vocabulary: the evidence window must contain at least one
    /// of these phrases, affirmed. Required non-empty — a relation with no
    /// vocabulary gate would let the model's say-so stand alone.
    pub require_in_sentence: Vec<String>,
}

/// What one directed run did — counts plus every rejection, verbatim.
#[derive(Debug, Serialize)]
pub struct DirectedOutcome {
    pub proposed: usize,
    pub facts_grounded: usize,
    /// Human-readable rejections, one per refusal (compatibility surface).
    pub skips: Vec<String>,
    /// The same rejections as structured records.
    pub refusals: Vec<Refusal>,
    pub extracted_by: String,
}

/// One model proposal, pre-gates.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectedProposal {
    pub source: String,
    pub source_type: String,
    pub target: String,
    pub target_type: String,
    pub relation: String,
    pub evidence: String,
    pub chunk_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectedResponse {
    facts: Vec<DirectedProposal>,
}

/// A directed completion's validated proposals, not yet gated or written.
/// Produced by [`directed_extract`] without touching the store, so a caller
/// can run the model call outside its write boundary and hand the result to
/// [`directed_apply`] once admission has been checked again.
#[derive(Debug, Clone)]
pub struct DirectedExtraction {
    taxonomy: Vec<DirectedRelation>,
    chunks: Vec<Chunk>,
    proposals: Vec<DirectedProposal>,
    extracted_by: String,
}

/// Extract directed facts from `chunks` and write the survivors.
///
/// One completion call over the given chunks — callers submit bounded
/// slices (the server route caps a request at one call's worth) and rely on
/// the per-chunk delete-and-rebuild reconciliation to make re-runs and
/// resubmissions idempotent.
pub async fn directed_ingest(
    backend: &dyn GraphBackend,
    space_id: &str,
    taxonomy: &[DirectedRelation],
    chunks: &[Chunk],
    provider: &dyn CompletionProvider,
) -> Result<DirectedOutcome> {
    let extraction = directed_extract(taxonomy, chunks, provider).await?;
    directed_apply(backend, space_id, &extraction).await
}

/// The completion half of [`directed_ingest`]: validate the request, make
/// the one model call and validate its whole envelope. Reads and writes
/// nothing in the store.
pub async fn directed_extract(
    taxonomy: &[DirectedRelation],
    chunks: &[Chunk],
    provider: &dyn CompletionProvider,
) -> Result<DirectedExtraction> {
    validate_taxonomy(taxonomy)?;
    if chunks.is_empty() {
        return Err(CogniGraphError::ValidationError("chunks is empty".into()));
    }
    let canonical = canonical_chunks(chunks);
    let chunks = canonical.as_ref();
    let taxonomy_text = taxonomy
        .iter()
        .map(|r| format!("- {}: {}", r.relation, r.description))
        .collect::<Vec<_>>()
        .join("\n");
    let excerpts = chunks
        .iter()
        .map(|c| format!("[chunk {}] {}", c.id, c.text))
        .collect::<Vec<_>>()
        .join("\n---\n");
    let response = provider
        .complete_json(
            DIRECTED_SYSTEM,
            &format!(
                "Taxonomy (assert only these relations):\n{taxonomy_text}\n\n\
                 Document excerpts:\n{excerpts}\n\n\
                 Extract the facts."
            ),
            &proposal_schema(taxonomy, chunks),
        )
        .await
        .map_err(|e| {
            cognigraph_embeddings::report("completion", "directed extraction", &e);
            CogniGraphError::ProviderUnavailable {
                provider: "completion",
            }
        })?;
    // Validate the entire envelope before any backend access. A malformed
    // response must never become an empty delete-and-rebuild replacement.
    let proposals = serde_json::from_value::<DirectedResponse>(response)
        .map_err(|e| {
            CogniGraphError::BackendError(format!(
                "directed completion returned invalid facts: {e}"
            ))
        })?
        .facts;

    Ok(DirectedExtraction {
        taxonomy: taxonomy.to_vec(),
        chunks: chunks.to_vec(),
        proposals,
        extracted_by: format!("directed:{}@{}", provider.model_name(), DIRECTED_POLICY),
    })
}

/// The write half of [`directed_ingest`]: gate the extracted proposals and
/// write the survivors into `space_id`.
pub async fn directed_apply(
    backend: &dyn GraphBackend,
    space_id: &str,
    extraction: &DirectedExtraction,
) -> Result<DirectedOutcome> {
    let DirectedExtraction {
        taxonomy,
        chunks,
        proposals,
        extracted_by,
    } = extraction;
    let chunks = chunks.as_slice();
    // The names already stored under every endpoint's key, so a different
    // name sharing a key is refused rather than merged into the stored one.
    let mut stored = BTreeMap::new();
    for proposal in proposals {
        for name in [&proposal.source, &proposal.target] {
            let key = entity_key(&canonical_text(name));
            if stored.contains_key(&key) {
                continue;
            }
            if let Some(name) = backend
                .get_document("entities", &key)
                .await?
                .as_ref()
                .and_then(|stored| stored.get("name"))
                .and_then(Value::as_str)
            {
                stored.insert(key, name.to_string());
            }
        }
    }
    let (grounded, mut entities, refusals) =
        gates::gate_directed_proposals_against(chunks, taxonomy, proposals, extracted_by, &stored);

    // Entity identity is first-writer-wins across the store: when a key
    // already holds the same name up to case and whitespace (the gates refused
    // any other), adopt the stored name and type so a later document's
    // wording cannot fork (or fail) an identity the graph already holds.
    for entity in &mut entities {
        if let Some(stored) = backend
            .get_document("entities", &entity_key(&entity.name))
            .await?
            && let (Some(name), Some(kind)) = (
                stored.get("name").and_then(Value::as_str),
                stored.get("entity_type").and_then(Value::as_str),
            )
        {
            entity.name = name.to_string();
            entity.entity_type = kind.to_string();
        }
    }

    let by_chunk: BTreeMap<String, Vec<GroundedFact>> =
        grounded
            .into_iter()
            .fold(BTreeMap::new(), |mut acc, (chunk_id, fact)| {
                acc.entry(chunk_id).or_default().push(fact);
                acc
            });
    let config = SpaceType {
        id: space_id.to_string(),
        name: space_id.to_string(),
        version: 1,
        description: "directed extraction (D12)".into(),
        entities,
        relation_rules: Vec::new(),
    };
    // The run replaces only its own facts of this taxonomy's relations: rule
    // facts and other taxonomies' facts over the same unchanged chunk stay.
    let scope = ConstructionScope::directed(taxonomy.iter().map(|r| r.relation.clone()));
    let facts_grounded =
        ingest_chunks_grounded_within(backend, space_id, &config, chunks, &scope, &|chunk| {
            by_chunk.get(&chunk.id).cloned().unwrap_or_default()
        })
        .await?;

    Ok(DirectedOutcome {
        proposed: proposals.len(),
        facts_grounded,
        skips: refusals.iter().map(|r| r.reason.clone()).collect(),
        refusals,
        extracted_by: extracted_by.clone(),
    })
}

mod gates;
mod prompt;
pub use gates::gate_directed_proposals;
#[cfg(test)]
use gates::{find_endpoint, find_loose};
use prompt::{DIRECTED_SYSTEM, proposal_schema, validate_taxonomy};

#[cfg(test)]
#[path = "directed_tests.rs"]
mod tests;
