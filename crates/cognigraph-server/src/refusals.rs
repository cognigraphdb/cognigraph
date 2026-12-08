//! Construction refusal ledger.
//!
//! What a deterministic gate declined to build is recorded in the generated
//! `construction_refusals` collection: deterministic keys (re-submitting the
//! same nomination records once), a per-tenant cap that drops the newest
//! rows rather than evicting history, and a write that happens in the same
//! request that produced the refusal.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use cognigraph_core::{BatchOp, CollectionType, GraphBackend, Result};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::system_collections::REFUSALS_COLLECTION;

/// Rows per tenant store; at the cap new refusals are reported, not stored.
pub const MAX_REFUSALS_PER_TENANT: usize = 10_000;

/// Request-level facts shared by every row of one construction call.
#[derive(Debug, Clone, Copy)]
pub struct RefusalContext<'a> {
    pub space_type: &'a str,
    /// `directed` or `propose`.
    pub origin: &'a str,
    /// Extraction policy revision when the origin has one.
    pub policy: Option<&'a str>,
    /// Model attribution, e.g. `directed:<model>@directed-policy-v4`.
    pub attribution: &'a str,
    pub actor: &'a str,
}

/// One refusal in the shape both origins can produce.
#[derive(Debug, Clone, Serialize)]
pub struct RefusalRow {
    pub gate: String,
    pub source: String,
    pub relation: String,
    pub target: String,
    pub chunk_id: Option<String>,
    pub evidence: Option<String>,
    pub reason: String,
}

impl From<&cognigraph_construct::refusals::Refusal> for RefusalRow {
    fn from(r: &cognigraph_construct::refusals::Refusal) -> Self {
        Self {
            gate: r.gate.code().into(),
            source: r.source.clone(),
            relation: r.relation.clone(),
            target: r.target.clone(),
            chunk_id: Some(r.chunk_id.clone()),
            evidence: Some(r.evidence.clone()),
            reason: r.reason.clone(),
        }
    }
}

/// What one ledger append did. `rows` echoes every input refusal with its
/// key and a `stored` flag; `stored` counts distinct rows now in the ledger.
#[derive(Debug, Default)]
pub struct LedgerOutcome {
    pub rows: Vec<Value>,
    pub stored: usize,
    pub dropped: usize,
    /// Why some rows could not be written, when a store error stopped them.
    pub error: Option<String>,
}

/// Identity of a refusal: origin, space, gate, triple, chunk and evidence.
/// Attribution, actor and reason wording are context, not identity.
pub fn refusal_key(ctx: &RefusalContext<'_>, row: &RefusalRow) -> String {
    let mut digest = Sha256::new();
    for part in [
        ctx.origin,
        ctx.space_type,
        &row.gate,
        &row.source,
        &row.relation,
        &row.target,
    ] {
        digest.update([0]);
        digest.update(part.as_bytes());
    }
    for optional in [&row.chunk_id, &row.evidence] {
        match optional {
            Some(value) => {
                digest.update([1]);
                digest.update(value.as_bytes());
            }
            None => digest.update([2]),
        }
    }
    let hex: String = digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("refusal-{hex}")
}

pub async fn record_refusals(
    backend: &dyn GraphBackend,
    ctx: &RefusalContext<'_>,
    refusals: &[RefusalRow],
) -> LedgerOutcome {
    record_refusals_capped(backend, ctx, refusals, MAX_REFUSALS_PER_TENANT).await
}

/// Append with an explicit cap (tests exercise the boundary directly).
///
/// Never fails: a store error is reported in [`LedgerOutcome::error`] and
/// every row it kept from the ledger comes back with `stored: false`, counted
/// as dropped. A row another request stored first counts as stored.
pub async fn record_refusals_capped(
    backend: &dyn GraphBackend,
    ctx: &RefusalContext<'_>,
    refusals: &[RefusalRow],
    cap: usize,
) -> LedgerOutcome {
    if refusals.is_empty() {
        return LedgerOutcome::default();
    }
    let recorded_at = now_secs();
    let docs: Vec<Value> = refusals
        .iter()
        .map(|row| refusal_doc(ctx, row, recorded_at))
        .collect();
    let (mut outcome, pending) = match plan(backend, &docs, cap).await {
        Ok(planned) => planned,
        Err(error) => {
            let mut outcome = LedgerOutcome {
                rows: docs,
                ..LedgerOutcome::default()
            };
            let all: Vec<usize> = (0..outcome.rows.len()).collect();
            outcome.unstore(&all, &error);
            return outcome;
        }
    };
    if let Err((written, error)) = write(backend, &docs, &pending).await {
        outcome.unstore(&pending[written..], &error);
    }
    outcome
}

impl LedgerOutcome {
    /// Mark the rows at `indices`, and the repeats of their keys in the
    /// same request, as kept from the ledger by `error`.
    fn unstore(&mut self, indices: &[usize], error: &cognigraph_core::CogniGraphError) {
        let keys: HashSet<String> = indices
            .iter()
            .filter_map(|&i| self.rows[i]["_key"].as_str().map(str::to_string))
            .collect();
        let mut uncounted: HashSet<String> = HashSet::new();
        for row in &mut self.rows {
            let Some(key) = row["_key"]
                .as_str()
                .filter(|k| keys.contains(*k))
                .map(str::to_string)
            else {
                continue;
            };
            if row["stored"] == json!(true) && uncounted.insert(key) {
                self.stored = self.stored.saturating_sub(1);
            }
            if row["stored"] != json!(false) {
                row["stored"] = json!(false);
                self.dropped += 1;
            }
        }
        self.error = Some(error.to_string());
    }
}

/// Decide each row's fate before writing: already recorded, new within the
/// cap, or dropped at the cap. Returns the outcome with `stored` flags set
/// as if every new row lands, and the indices of the rows to insert.
async fn plan(
    backend: &dyn GraphBackend,
    docs: &[Value],
    cap: usize,
) -> Result<(LedgerOutcome, Vec<usize>)> {
    let mut outcome = LedgerOutcome::default();
    let existing = backend
        .list_collections()
        .await?
        .into_iter()
        .find(|c| c.name == REFUSALS_COLLECTION)
        .map(|c| usize::try_from(c.count).unwrap_or(usize::MAX));
    let mut capacity = cap.saturating_sub(existing.unwrap_or(0));
    let mut seen: HashSet<&str> = HashSet::new();
    let mut pending = Vec::new();
    for (i, doc) in docs.iter().enumerate() {
        let key = doc["_key"].as_str().unwrap_or_default();
        let stored = if seen.contains(key) {
            true
        } else if existing.is_some()
            && backend
                .get_document(REFUSALS_COLLECTION, key)
                .await?
                .is_some()
        {
            seen.insert(key);
            outcome.stored += 1;
            true
        } else if capacity > 0 {
            capacity -= 1;
            seen.insert(key);
            outcome.stored += 1;
            pending.push(i);
            true
        } else {
            outcome.dropped += 1;
            false
        };
        let mut row = doc.clone();
        row["stored"] = json!(stored);
        outcome.rows.push(row);
    }
    Ok((outcome, pending))
}

/// Insert the planned rows in one batch. When the batch fails (a concurrent
/// request stored one of the rows first, or the store refuses batches), each
/// row is inserted on its own and a row already present counts as written.
/// On error, returns how many of `pending` were written before it.
async fn write(
    backend: &dyn GraphBackend,
    docs: &[Value],
    pending: &[usize],
) -> std::result::Result<(), (usize, cognigraph_core::CogniGraphError)> {
    if pending.is_empty() {
        return Ok(());
    }
    backend
        .ensure_collection(REFUSALS_COLLECTION, CollectionType::Document)
        .await
        .map_err(|error| (0, error))?;
    let ops = pending
        .iter()
        .map(|&i| BatchOp::Insert {
            collection: REFUSALS_COLLECTION.into(),
            doc: docs[i].clone(),
        })
        .collect();
    if backend.execute_batch(ops).await.is_ok() {
        return Ok(());
    }
    for (written, &i) in pending.iter().enumerate() {
        match backend
            .create_document(REFUSALS_COLLECTION, docs[i].clone())
            .await
        {
            Ok(_) | Err(cognigraph_core::CogniGraphError::DocumentConflict(_)) => {}
            Err(error) => return Err((written, error)),
        }
    }
    Ok(())
}

fn refusal_doc(ctx: &RefusalContext<'_>, row: &RefusalRow, recorded_at: f64) -> Value {
    json!({
        "_key": refusal_key(ctx, row),
        "space_type": ctx.space_type,
        "origin": ctx.origin,
        "gate": row.gate,
        "source": row.source,
        "relation": row.relation,
        "target": row.target,
        "chunk_id": row.chunk_id,
        "evidence": row.evidence,
        "reason": row.reason,
        "policy": ctx.policy,
        "attribution": ctx.attribution,
        "actor": ctx.actor,
        "recorded_at": recorded_at,
    })
}

/// Put the ledger outcome on a construction response. A ledger failure is
/// reported, never allowed to fail the construction that already happened.
pub fn attach(response: &mut Value, outcome: LedgerOutcome) {
    if let Some(error) = &outcome.error {
        tracing::warn!(error = %error, "construction refusal ledger write failed");
        response["refusals_error"] = json!(error);
    }
    response["refusals"] = json!(outcome.rows);
    response["refusals_stored"] = json!(outcome.stored);
    response["refusals_dropped"] = json!(outcome.dropped);
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests;
