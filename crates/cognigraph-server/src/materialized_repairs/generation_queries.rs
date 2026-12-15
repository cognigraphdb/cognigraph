//! Generation queries.

use super::*;

impl PromotionManager {
    pub async fn get_semantic_repair_generation(
        &self,
        tenant: &str,
        incarnation: &str,
        id: &str,
    ) -> Result<SemanticRepairGenerationRecord, CogniGraphError> {
        require_native_atomic_backend(self)?;
        validate_record_id("semantic_repair_generation_id", id)?;
        if !self.repository_for_reading(tenant).await? {
            return Err(not_found("semantic repair generations", id));
        }
        let key = scoped_key(tenant, incarnation, "m26g", id);
        let record = self
            .get_authority_raw::<SemanticRepairGenerationRecord>(
                tenant,
                SEMANTIC_REPAIR_GENERATIONS_COLLECTION,
                &key,
            )
            .await?
            .ok_or_else(|| not_found("semantic repair generations", id))?;
        self.validate_stored_semantic_repair_generation(&record, tenant, incarnation)
            .await?;
        Ok(record)
    }

    pub async fn list_semantic_repair_generations(
        &self,
        tenant: &str,
        incarnation: &str,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<(Vec<SemanticRepairGenerationRecord>, Option<String>), CogniGraphError> {
        require_native_atomic_backend(self)?;
        if !(1..=MAX_M26_LIST_PAGE_SIZE).contains(&limit) {
            return Err(validation(format!(
                "M26 generation page limit must be between 1 and {MAX_M26_LIST_PAGE_SIZE}"
            )));
        }
        if !self.repository_for_reading(tenant).await? {
            return Ok((Vec::new(), None));
        }
        let prefix = scoped_key(tenant, incarnation, "m26g", "");
        if let Some(cursor) = cursor
            && !cursor.starts_with(&prefix)
        {
            return Err(validation("M26 generation cursor belongs to another scope"));
        }
        let keys = self
            .scoped_record_keys(
                SEMANTIC_REPAIR_GENERATIONS_COLLECTION,
                &prefix,
                cursor,
                limit + 1,
            )
            .await?;
        let next_cursor = (keys.len() > limit).then(|| keys[limit - 1].clone());
        let mut records = Vec::with_capacity(keys.len().min(limit));
        for key in keys.into_iter().take(limit) {
            let record = self
                .get_authority_raw::<SemanticRepairGenerationRecord>(
                    tenant,
                    SEMANTIC_REPAIR_GENERATIONS_COLLECTION,
                    &key,
                )
                .await?
                .ok_or_else(|| conflict("M26 generation vanished during listing"))?;
            self.validate_stored_semantic_repair_generation(&record, tenant, incarnation)
                .await?;
            records.push(record);
        }
        Ok((records, next_cursor))
    }

    /// The stored generation whose Idempotency-Key hash is `key_hash`: found
    /// among the summaries, then read in full alone.
    pub(super) async fn generation_by_idempotency_locked(
        &self,
        tenant: &str,
        summaries: &[GenerationSummary],
        key_hash: &str,
    ) -> Result<Option<SemanticRepairGenerationRecord>, CogniGraphError> {
        let mut matching = summaries
            .iter()
            .filter(|summary| summary.idempotency_key_hash == key_hash);
        let Some(first) = matching.next() else {
            return Ok(None);
        };
        if matching.next().is_some() {
            return Err(conflict(
                "M26 generation idempotency-key hash has duplicate immutable authority",
            ));
        }
        let record = self
            .get_authority_raw::<SemanticRepairGenerationRecord>(
                tenant,
                SEMANTIC_REPAIR_GENERATIONS_COLLECTION,
                &first.key,
            )
            .await?
            .ok_or_else(|| conflict("M26 generation vanished during validation"))?;
        if record.idempotency_key_hash != key_hash {
            let error = conflict("M26 generation summary differs from its stored record");
            self.record_integrity_error(tenant, &error);
            return Err(error);
        }
        Ok(Some(record))
    }

    /// The tenant's stored generations as the projected fields that
    /// capacity and the Idempotency-Key check need, without reading any
    /// generation in full.
    pub(crate) async fn generation_summaries_locked(
        &self,
        tenant: &str,
        incarnation: &str,
    ) -> Result<Vec<GenerationSummary>, CogniGraphError> {
        let prefix = scoped_key(tenant, incarnation, "m26g", "");
        let fields = [
            "target".to_string(),
            "idempotency_key_hash".to_string(),
            "canonical_record_bytes".to_string(),
        ];
        let mut after = prefix.clone();
        let mut summaries = Vec::new();
        'pages: loop {
            let rows = self
                .backend
                .list_documents_after_key(
                    SEMANTIC_REPAIR_GENERATIONS_COLLECTION,
                    Some(&after),
                    &fields,
                    256,
                )
                .await?;
            if rows.is_empty() {
                break;
            }
            for value in rows {
                let key = value
                    .get("_key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| conflict("M26 authority record is missing `_key`"))?
                    .to_string();
                if !key.starts_with(&prefix) {
                    break 'pages;
                }
                after.clone_from(&key);
                let summary: GenerationSummaryFields =
                    serde_json::from_value(value).map_err(|error| {
                        let error = crate::stored_record::unparseable(
                            SEMANTIC_REPAIR_GENERATIONS_COLLECTION,
                            &key,
                            error,
                        );
                        self.record_integrity_error(tenant, &error);
                        error
                    })?;
                summaries.push(GenerationSummary {
                    key,
                    space_type: summary.target.space_type,
                    idempotency_key_hash: summary.idempotency_key_hash,
                    canonical_record_bytes: summary.canonical_record_bytes,
                });
                if summaries.len() > MAX_M26_GENERATIONS_PER_TENANT {
                    return Err(conflict("M26 tenant generation quota is already exceeded"));
                }
            }
        }
        Ok(summaries)
    }

    pub(super) async fn all_semantic_repair_generations_locked(
        &self,
        tenant: &str,
        incarnation: &str,
    ) -> Result<Vec<SemanticRepairGenerationRecord>, CogniGraphError> {
        let prefix = scoped_key(tenant, incarnation, "m26g", "");
        let keys = self
            .scoped_record_keys(
                SEMANTIC_REPAIR_GENERATIONS_COLLECTION,
                &prefix,
                None,
                MAX_M26_GENERATIONS_PER_TENANT + 1,
            )
            .await?;
        if keys.len() > MAX_M26_GENERATIONS_PER_TENANT {
            return Err(conflict("M26 tenant generation quota is already exceeded"));
        }
        let mut records = Vec::with_capacity(keys.len());
        for key in keys {
            records.push(
                self.get_authority_raw::<SemanticRepairGenerationRecord>(
                    tenant,
                    SEMANTIC_REPAIR_GENERATIONS_COLLECTION,
                    &key,
                )
                .await?
                .ok_or_else(|| conflict("M26 generation vanished during validation"))?,
            );
        }
        Ok(records)
    }
}

/// A stored generation as capacity and the Idempotency-Key check see it.
#[derive(Debug, Clone)]
pub(crate) struct GenerationSummary {
    pub(crate) key: String,
    pub(crate) space_type: String,
    pub(crate) idempotency_key_hash: String,
    pub(crate) canonical_record_bytes: u64,
}

impl GenerationSummary {
    pub(super) fn of(record: &SemanticRepairGenerationRecord) -> Self {
        Self {
            key: record.key.clone(),
            space_type: record.target.space_type.clone(),
            idempotency_key_hash: record.idempotency_key_hash.clone(),
            canonical_record_bytes: record.canonical_record_bytes,
        }
    }
}

#[derive(Deserialize)]
struct GenerationSummaryFields {
    target: PromotionTarget,
    idempotency_key_hash: String,
    canonical_record_bytes: u64,
}
