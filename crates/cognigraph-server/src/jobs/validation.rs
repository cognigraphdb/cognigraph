//! Validation.

use super::*;

/// Promotion-grade evaluation is deliberately stricter than the legacy
/// diagnostic evaluator. The latter keeps accepting old empty/malformed
/// fixtures for compatibility; an M18 context may only freeze a non-empty,
/// unambiguous distinct-fact union.
pub(super) fn validate_promotion_eval_spec(
    eval: &EvalSpec,
) -> Result<(usize, usize), CogniGraphError> {
    if eval.space_id.trim().is_empty() {
        return Err(CogniGraphError::ValidationError(
            "promotion evaluation space_id is empty".into(),
        ));
    }
    if eval.questions.is_empty() {
        return Err(CogniGraphError::ValidationError(
            "promotion evaluation requires at least one question".into(),
        ));
    }

    let mut question_ids = std::collections::HashSet::new();
    let mut expected = std::collections::HashSet::new();
    let mut forbidden = std::collections::HashSet::new();
    for question in &eval.questions {
        let id = question.id.trim();
        if id.is_empty() || !question_ids.insert(id.to_string()) {
            return Err(CogniGraphError::ValidationError(
                "promotion evaluation question ids must be non-empty and unique".into(),
            ));
        }
        for (kind, raw, output) in [
            ("expected", &question.expected_facts, &mut expected),
            ("forbidden", &question.forbidden_facts, &mut forbidden),
        ] {
            for fact in raw {
                let Ok(parsed) = cognigraph_construct::Fact::parse_strict(fact) else {
                    return Err(CogniGraphError::ValidationError(format!(
                        "promotion evaluation question `{id}` has malformed {kind} fact `{fact}`"
                    )));
                };
                output.insert(parsed);
            }
        }
    }
    if expected.is_empty() || forbidden.is_empty() {
        return Err(CogniGraphError::ValidationError(
            "promotion evaluation requires positive expected and forbidden denominators".into(),
        ));
    }
    if let Some(overlap) = expected.intersection(&forbidden).next() {
        return Err(CogniGraphError::ValidationError(format!(
            "promotion evaluation fact appears in both expected and forbidden sets: {} --{}--> {}",
            overlap.source, overlap.relation, overlap.target
        )));
    }
    Ok((expected.len(), forbidden.len()))
}
pub(super) fn fact_lines(facts: &[cognigraph_construct::Fact]) -> Vec<String> {
    facts
        .iter()
        .map(|fact| format!("{} --{}--> {}", fact.source, fact.relation, fact.target))
        .collect()
}
/// Submission and replay both look up this exact tenant-scoped key.
pub(super) fn submission_id(tenant: &str, incarnation: &str, key_hash: &str) -> String {
    digest_bytes(format!("{tenant}\0{incarnation}\0{key_hash}").as_bytes())
}

impl JobHeader {
    pub(super) fn validate_submission_key(&self, key: &str) -> Result<(), CogniGraphError> {
        let hash = &self.idempotency_key_hash;
        // Only input digests have a historical prefixed spelling. Key hashes
        // have always been the bare lowercase output of digest_bytes.
        if self.id != key
            || hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            || submission_id(&self.tenant, &self.tenant_incarnation, hash) != key
        {
            return Err(CogniGraphError::DocumentConflict(format!(
                "job {} has a mismatched submission identity",
                key
            )));
        }
        Ok(())
    }

    /// A final checkpoint can precede the terminal status transition.
    /// Check against the frozen work, never today's collection contents.
    pub(super) fn validate_progress(&self, payload: &JobPayload) -> Result<(), CogniGraphError> {
        // Each counter has exactly one producer. Evaluations are unbatched
        // but must still satisfy this rule, as must older records on replay.
        for (field, count, writer) in [
            (
                "facts_grounded",
                self.progress.facts_grounded,
                JobKind::ConstructIngest,
            ),
            (
                "side_views_written",
                self.progress.side_views_written,
                JobKind::SideviewsGenerate,
            ),
        ] {
            if count != 0 && (self.kind != writer || payload.kind() != writer) {
                return Err(CogniGraphError::DocumentConflict(format!(
                    "job {} cannot record {field} for this kind of work",
                    self.id
                )));
            }
        }
        let Some((total, width)) = payload.batch() else {
            return Ok(());
        };
        let done = self.progress.completed;
        // The last batch can be short. No positive checkpoint precedes
        // the first worker claim, even on a job canceled while queued.
        if width == 0
            || self.progress.total != total
            || done > total
            || (done != total && !done.is_multiple_of(width))
            || (done > 0 && self.attempt == 0)
            || (done == 0
                && (self.progress.facts_grounded != 0 || self.progress.side_views_written != 0))
            || (self.status == JobStatus::Succeeded && done != total)
        {
            return Err(CogniGraphError::DocumentConflict(format!(
                "job {} has progress inconsistent with its frozen work",
                self.id
            )));
        }
        if self.status != JobStatus::Succeeded {
            return Ok(());
        }
        // Older results may omit counters. When present each one must
        // match its own unit, including writes that need not equal inputs.
        let check = |field: &str, expected: usize| {
            if let Some(value) = self.result.as_ref().and_then(|r| r.get(field))
                && value.as_u64() != Some(expected as u64)
            {
                return Err(CogniGraphError::DocumentConflict(format!(
                    "job {} reports an inconsistent {field} count",
                    self.id
                )));
            }
            Ok(())
        };
        match payload {
            JobPayload::Ingest {
                accepted_neurons, ..
            } => {
                check("chunks", total)?;
                check("accepted_neurons", accepted_neurons.len())?;
                check("facts_grounded", self.progress.facts_grounded)
            }
            JobPayload::SideviewsGenerate { .. } => {
                check("documents", total)?;
                check("side_views_written", self.progress.side_views_written)
            }
            JobPayload::Draft { .. } => check("documents", total),
            JobPayload::Evaluate { .. } => Ok(()),
        }
    }
}

/// A collection enumerates each key once. Do not normalize identifiers or
/// consult today's collection to reconstruct historical membership.
pub(super) fn validate_sideview_source(
    collection: &str,
    keys: &[String],
) -> Result<(), CogniGraphError> {
    // Apply stable identity rules even to an empty detached list. Current
    // generated names can be newer than the job (construction_refusals).
    if is_system_collection(collection)
        || is_managed_collection(collection)
        || matches!(
            collection,
            crate::system_collections::SIDE_VIEWS_COLLECTION | "fact_semantics"
        )
    {
        return Err(CogniGraphError::ValidationError(
            "invalid side-view source collection".into(),
        ));
    }
    crate::side_views::require_source_identity(&cognigraph_core::DocumentId::new(collection, ""))?;
    let mut seen = HashSet::new();
    if keys.len() > MAX_SIDEVIEW_DOCS || !keys.iter().all(|key| seen.insert(key)) {
        return Err(CogniGraphError::ValidationError(format!(
            "side-view generation requires at most {MAX_SIDEVIEW_DOCS} distinct source keys"
        )));
    }
    Ok(())
}

impl JobRecord {
    /// A successful replay can come from an older, less strict import.
    pub(super) fn validate_replayed_success(&self) -> Result<(), CogniGraphError> {
        if self.status == JobStatus::Succeeded {
            self.validate_progress(&self.body.payload)?;
        }
        Ok(())
    }
}

pub(super) fn validate_idempotency_key(key: &str) -> Result<(), CogniGraphError> {
    if key.is_empty() || key.len() > 128 || !key.bytes().all(|byte| (0x20..=0x7e).contains(&byte)) {
        return Err(CogniGraphError::ValidationError(
            "Idempotency-Key must be 1-128 printable ASCII characters".into(),
        ));
    }
    Ok(())
}
pub(super) fn validate_reason(reason: Option<&str>) -> Result<(), CogniGraphError> {
    if reason.is_some_and(|reason| reason.len() > MAX_OPERATOR_REASON_BYTES) {
        return Err(CogniGraphError::ValidationError(format!(
            "operator reason exceeds {MAX_OPERATOR_REASON_BYTES} bytes"
        )));
    }
    Ok(())
}
/// Stored evaluation headers can carry a qualified digest. Admission
/// computes bare hex, as do body repair and recovery.
pub(super) fn same_input_digest(stored: &str, computed: &str) -> bool {
    stored.strip_prefix("sha256:").unwrap_or(stored) == computed
}

impl JobRecord {
    pub(super) fn input_digest_matches(&self) -> Result<bool, CogniGraphError> {
        let digest = digest_json(&json!({"kind": self.kind, "input": &self.body.input}))?;
        Ok(same_input_digest(&self.input_digest, &digest))
    }
}

/// Use the same serialized representation for submitted and restored inputs.
/// The start of the refusal of an input over the size limit.
pub(super) const INPUT_TOO_LARGE: &str = "job input exceeds";

pub(super) fn validate_input_size(input: &Value) -> Result<(), CogniGraphError> {
    if serde_json::to_vec(input)?.len() > MAX_JOB_INPUT_BYTES {
        return Err(CogniGraphError::ValidationError(format!(
            "{INPUT_TOO_LARGE} {MAX_JOB_INPUT_BYTES} bytes"
        )));
    }
    Ok(())
}

pub(super) fn digest_json(value: &Value) -> Result<String, CogniGraphError> {
    let canonical = canonical_json(value);
    Ok(digest_bytes(&serde_json::to_vec(&canonical)?))
}
pub(super) fn canonical_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut fields = map.iter().collect::<Vec<_>>();
            fields.sort_by_key(|(left, _)| *left);
            let mut result = serde_json::Map::new();
            for (key, value) in fields {
                result.insert(key.clone(), canonical_json(value));
            }
            Value::Object(result)
        }
        Value::Array(values) => Value::Array(values.iter().map(canonical_json).collect()),
        other => other.clone(),
    }
}
pub(super) fn digest_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest
        .iter()
        .fold(String::with_capacity(64), |mut output, byte| {
            let _ = write!(output, "{byte:02x}");
            output
        })
}
pub(super) fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}
