//! Target history.

use super::*;

impl PromotionManager {
    pub(super) async fn target_decisions(
        &self,
        tenant: &str,
        incarnation: &str,
        target: &PromotionTarget,
    ) -> Result<Vec<PromotionDecision>, CogniGraphError> {
        let predicates = [
            FieldPredicate {
                path: vec!["tenant".into()],
                op: PredicateOp::Eq,
                value: json!(tenant),
            },
            FieldPredicate {
                path: vec!["tenant_incarnation".into()],
                op: PredicateOp::Eq,
                value: json!(incarnation),
            },
            FieldPredicate {
                path: vec!["target".into(), "space_type".into()],
                op: PredicateOp::Eq,
                value: json!(target.space_type),
            },
            FieldPredicate {
                path: vec!["target".into(), "channel".into()],
                op: PredicateOp::Eq,
                value: json!(target.channel),
            },
        ];
        let fields = promotion_record_fields(DECISIONS_COLLECTION)?;
        let rows = self
            .backend
            .list_documents_filtered(DECISIONS_COLLECTION, &predicates, Some(&fields), None, None)
            .await?;
        rows.into_iter()
            .map(|value| {
                let record: PromotionDecision = serde_json::from_value(value).map_err(|error| {
                    let error = CogniGraphError::from(error);
                    self.record_integrity_error(tenant, &error);
                    error
                })?;
                self.validate_stored_decision(&record, tenant, incarnation)?;
                if record.target != *target {
                    let error =
                        conflict("promotion target decision filter returned another target");
                    self.record_integrity_error(tenant, &error);
                    return Err(error);
                }
                Ok(record)
            })
            .collect()
    }

    /// Fence the tenant's promotion mutations until recovery. Replaces any
    /// earlier entry, so a head-projection entry no longer clears on its own.
    pub(crate) fn record_error(&self, tenant: &str, error: String) {
        let mut errors = self.errors.lock().expect("promotion health lock");
        self.head_projection_failures
            .lock()
            .expect("promotion head failure lock")
            .remove(tenant);
        errors.insert(tenant.into(), error);
    }

    /// Fence on an error met while reading or checking stored authority,
    /// unless the store itself could not be read or written.
    pub(crate) fn record_integrity_error(&self, tenant: &str, error: &CogniGraphError) {
        self.record_integrity_failure(tenant, error, error.to_string());
    }

    /// `record_integrity_error` with a caller-worded message.
    pub(crate) fn record_integrity_failure(
        &self,
        tenant: &str,
        error: &CogniGraphError,
        message: String,
    ) {
        if !is_store_access_error(error) {
            self.record_error(tenant, message);
        }
    }

    /// Fence after a committed decision whose head could not be written. A
    /// replay of the request or a reconciliation of the same target that
    /// writes the head clears it; an earlier fence is kept as it is.
    pub(crate) fn record_head_projection_failure(
        &self,
        tenant: &str,
        head_key: String,
        message: String,
    ) {
        let mut errors = self.errors.lock().expect("promotion health lock");
        if errors.contains_key(tenant) {
            return;
        }
        self.head_projection_failures
            .lock()
            .expect("promotion head failure lock")
            .insert(tenant.into(), head_key);
        errors.insert(tenant.into(), message);
    }

    /// Lift a fence set by `record_head_projection_failure` for `head_key`.
    /// Any other fence stays until recovery.
    pub(crate) fn clear_head_projection_failure(&self, tenant: &str, head_key: &str) {
        let mut errors = self.errors.lock().expect("promotion health lock");
        let mut heads = self
            .head_projection_failures
            .lock()
            .expect("promotion head failure lock");
        if heads.get(tenant).map(String::as_str) == Some(head_key) {
            heads.remove(tenant);
            errors.remove(tenant);
        }
    }

    /// Lift every fence on the tenant (recovery succeeded or it was retired).
    pub(crate) fn clear_latch(&self, tenant: &str) {
        let mut errors = self.errors.lock().expect("promotion health lock");
        self.head_projection_failures
            .lock()
            .expect("promotion head failure lock")
            .remove(tenant);
        errors.remove(tenant);
    }

    pub(crate) fn ensure_mutations_healthy(&self, tenant: &str) -> Result<(), CogniGraphError> {
        if let Some(error) = self
            .errors
            .lock()
            .expect("promotion health lock")
            .get(tenant)
            .cloned()
        {
            return Err(CogniGraphError::ConnectionError(format!(
                "promotion authority is degraded; new mutations are blocked until recovery succeeds: {error}"
            )));
        }
        Ok(())
    }

    pub(crate) fn ensure_tenant_active(&self, tenant: &str) -> Result<(), CogniGraphError> {
        if self
            .paused_tenants
            .lock()
            .expect("promotion tenant fence lock")
            .contains(tenant)
        {
            return Err(CogniGraphError::Forbidden(format!(
                "tenant `{tenant}` promotion operations are suspended"
            )));
        }
        Ok(())
    }
}

/// Whether the error reports that the store could not be read or written.
/// Such an error says nothing about the stored records, and a lasting store
/// fault repeats on the next read, so it is returned without fencing the
/// tenant. Promotion, governance and repair code report a record that was
/// read and refused with another variant.
pub(crate) fn is_store_access_error(error: &CogniGraphError) -> bool {
    matches!(error, CogniGraphError::BackendError(_))
}
