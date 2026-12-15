//! Listing.

use super::*;

impl PromotionManager {
    pub(crate) async fn list_governance_records<T>(
        &self,
        collection: &str,
        tenant: &str,
        incarnation: &str,
        kind: &str,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<PromotionPage<T>, CogniGraphError>
    where
        T: DeserializeOwned,
    {
        if !(1..=MAX_PAGE_SIZE).contains(&limit) {
            return Err(validation(format!(
                "governance list limit must be between 1 and {MAX_PAGE_SIZE}"
            )));
        }
        self.ensure_governance_repository(tenant).await?;
        if is_semantic_repair_collection(collection) {
            return self
                .list_semantic_repair_records(collection, tenant, incarnation, kind, limit, cursor)
                .await;
        }
        let prefix = scoped_key(tenant, incarnation, kind, "");
        let after = cursor.unwrap_or(&prefix);
        if !after.starts_with(&prefix) {
            return Err(validation("governance cursor belongs to another scope"));
        }
        // A keyset page: the next `limit + 1` keys of the tenant's range,
        // then each record of the page read alone.
        let rows = self
            .backend
            .list_documents_after_key(
                collection,
                Some(after),
                &["_key".into()],
                limit.saturating_add(1),
            )
            .await?;
        let mut keys = Vec::with_capacity(rows.len());
        for value in rows {
            let Some(key) = value.get("_key").and_then(Value::as_str) else {
                let error = conflict("governance record is missing `_key`");
                self.record_integrity_error(tenant, &error);
                return Err(error);
            };
            if !key.starts_with(&prefix) {
                break;
            }
            keys.push(key.to_string());
        }
        let has_more = keys.len() > limit;
        if has_more {
            keys.truncate(limit);
        }
        let mut records = Vec::with_capacity(keys.len());
        for key in &keys {
            // A record removed since its key was listed (a retired tenant
            // or an import) is left out, as a later listing would.
            let Some(value) = self.backend.get_document(collection, key).await? else {
                continue;
            };
            let record: T = parse_stored(collection, key, value)
                .inspect_err(|error| self.record_integrity_error(tenant, error))?;
            records.push(record);
        }
        Ok(PromotionPage {
            records,
            next_cursor: has_more.then(|| keys.last().cloned()).flatten(),
        })
    }

    pub(super) async fn list_semantic_repair_records<T: DeserializeOwned>(
        &self,
        collection: &str,
        tenant: &str,
        incarnation: &str,
        kind: &str,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<PromotionPage<T>, CogniGraphError> {
        let prefix = scoped_key(tenant, incarnation, kind, "");
        let requested_after = cursor.unwrap_or(&prefix).to_string();
        if !requested_after.starts_with(&prefix) {
            return Err(validation("governance cursor belongs to another scope"));
        }
        // Public pagination is a true keyset window: one small key-only query
        // and at most `limit` full-record fetches. Global count/aggregate
        // validation remains mandatory at admission, recovery, snapshot
        // preflight, and current-authority resolution.
        let projected = vec!["_key".into()];
        let rows = self
            .backend
            .list_documents_after_key(
                collection,
                Some(&requested_after),
                &projected,
                limit.saturating_add(1),
            )
            .await?;
        let mut keys = Vec::with_capacity(limit.saturating_add(1));
        for projected_value in rows {
            let key = projected_value
                .get("_key")
                .and_then(Value::as_str)
                .ok_or_else(|| conflict("semantic repair record is missing `_key`"))?;
            if !key.starts_with(&prefix) {
                break;
            }
            keys.push(key.to_string());
        }
        let has_more = keys.len() > limit;
        if has_more {
            keys.truncate(limit);
        }

        let mut records = Vec::with_capacity(keys.len());
        let mut candidate_bytes = 0_usize;
        for key in &keys {
            records.push(
                self.load_semantic_repair_record(collection, tenant, key, &mut candidate_bytes)
                    .await?,
            );
        }
        Ok(PromotionPage {
            records,
            next_cursor: has_more.then(|| keys.last().cloned()).flatten(),
        })
    }
}
