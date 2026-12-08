//! One Idempotency-Key namespace for all signed authority of a tenant.
//!
//! Stored-authority validation refuses a tenant whose signed records share an
//! idempotency-key hash, whatever their kind. Admission has to refuse the same
//! reuse before a record is stored: the records are append-only, so one
//! accepted request would leave authority that never validates again.
//! Both sides iterate [`AuthorityRecordKind::ALL`], so a new signed
//! record kind joins the namespace in one place.

use super::*;

/// The signed record kinds that share one idempotency-key namespace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuthorityRecordKind {
    GovernanceKey,
    KeyRevocation,
    PolicyRevision,
    PolicyApproval,
    SemanticRepairRevision,
    SemanticRepairReview,
    ArtifactAttestation,
}

impl AuthorityRecordKind {
    pub(crate) const ALL: [Self; 7] = [
        Self::GovernanceKey,
        Self::KeyRevocation,
        Self::PolicyRevision,
        Self::PolicyApproval,
        Self::SemanticRepairRevision,
        Self::SemanticRepairReview,
        Self::ArtifactAttestation,
    ];

    pub(crate) fn collection(self) -> &'static str {
        match self {
            Self::GovernanceKey => GOVERNANCE_KEYS_COLLECTION,
            Self::KeyRevocation => GOVERNANCE_KEY_REVOCATIONS_COLLECTION,
            Self::PolicyRevision => POLICY_REVISIONS_COLLECTION,
            Self::PolicyApproval => POLICY_APPROVALS_COLLECTION,
            Self::SemanticRepairRevision => SEMANTIC_REPAIR_REVISIONS_COLLECTION,
            Self::SemanticRepairReview => SEMANTIC_REPAIR_REVIEWS_COLLECTION,
            Self::ArtifactAttestation => ARTIFACT_ATTESTATIONS_COLLECTION,
        }
    }

    /// The record-kind segment of the scoped storage key.
    pub(crate) fn key_segment(self) -> &'static str {
        match self {
            Self::GovernanceKey => "gk",
            Self::KeyRevocation => "gkr",
            Self::PolicyRevision => "pr",
            Self::PolicyApproval => "pa",
            Self::SemanticRepairRevision => "srr",
            Self::SemanticRepairReview => "srrv",
            Self::ArtifactAttestation => "aa",
        }
    }
}

impl GovernanceAuthority {
    fn idempotency_key_hashes(&self, kind: AuthorityRecordKind) -> Vec<&str> {
        fn hashes<'a, T: 'a>(
            records: impl Iterator<Item = &'a T>,
            hash: impl Fn(&'a T) -> &'a String,
        ) -> Vec<&'a str> {
            records.map(|record| hash(record).as_str()).collect()
        }
        match kind {
            AuthorityRecordKind::GovernanceKey => {
                hashes(self.keys.values(), |record| &record.idempotency_key_hash)
            }
            AuthorityRecordKind::KeyRevocation => hashes(self.revocations.values(), |record| {
                &record.idempotency_key_hash
            }),
            AuthorityRecordKind::PolicyRevision => hashes(self.policies.values(), |record| {
                &record.idempotency_key_hash
            }),
            AuthorityRecordKind::PolicyApproval => hashes(self.approvals.values(), |record| {
                &record.idempotency_key_hash
            }),
            AuthorityRecordKind::SemanticRepairRevision => {
                hashes(self.semantic_repair_revisions.values(), |record| {
                    &record.idempotency_key_hash
                })
            }
            AuthorityRecordKind::SemanticRepairReview => {
                hashes(self.semantic_repair_reviews.values(), |record| {
                    &record.idempotency_key_hash
                })
            }
            AuthorityRecordKind::ArtifactAttestation => hashes(self.artifacts.values(), |record| {
                &record.idempotency_key_hash
            }),
        }
    }

    /// Every stored signed record of a tenant has its own idempotency-key hash.
    pub(super) fn ensure_idempotency_hashes_unique(&self) -> Result<(), CogniGraphError> {
        let mut seen = HashSet::new();
        for kind in AuthorityRecordKind::ALL {
            for hash in self.idempotency_key_hashes(kind) {
                if !seen.insert(hash) {
                    return Err(conflict("governance records reuse an idempotency-key hash"));
                }
            }
        }
        Ok(())
    }
}

impl PromotionManager {
    /// Refuse an idempotency-key hash that any signed record of this tenant
    /// already carries. The caller holds the transition lock and has already
    /// returned an exact replay of its own record.
    pub(crate) async fn ensure_authority_idempotency_available_locked(
        &self,
        tenant: &str,
        incarnation: &str,
        idempotency_key_hash: &str,
    ) -> Result<(), CogniGraphError> {
        for kind in AuthorityRecordKind::ALL {
            if self
                .authority_idempotency_hash_exists_locked(
                    kind,
                    tenant,
                    incarnation,
                    idempotency_key_hash,
                )
                .await?
            {
                return Err(conflict(
                    "Idempotency-Key was already used for different signed authority",
                ));
            }
        }
        Ok(())
    }

    /// Whether one record of `kind` in this tenant incarnation carries the
    /// hash. A keyset scan of the tenant's own key range, projected to the
    /// compared fields, so the check reads neither other tenants' records
    /// nor whole bodies.
    async fn authority_idempotency_hash_exists_locked(
        &self,
        kind: AuthorityRecordKind,
        tenant: &str,
        incarnation: &str,
        idempotency_key_hash: &str,
    ) -> Result<bool, CogniGraphError> {
        let prefix = scoped_key(tenant, incarnation, kind.key_segment(), "");
        let fields = [
            "_key".to_string(),
            "tenant".to_string(),
            "tenant_incarnation".to_string(),
            "idempotency_key_hash".to_string(),
        ];
        let mut after = prefix.clone();
        loop {
            let rows = self
                .backend
                .list_documents_after_key(kind.collection(), Some(&after), &fields, 256)
                .await?;
            if rows.is_empty() {
                return Ok(false);
            }
            let mut advanced = false;
            for record in rows {
                let key = record
                    .get("_key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| conflict("signed authority record is missing `_key`"))?;
                if !key.starts_with(&prefix) {
                    return Ok(false);
                }
                after = key.to_string();
                advanced = true;
                if record.get("tenant").and_then(Value::as_str) != Some(tenant)
                    || record.get("tenant_incarnation").and_then(Value::as_str) != Some(incarnation)
                {
                    return Err(conflict("signed authority record scope is malformed"));
                }
                let hash = record
                    .get("idempotency_key_hash")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        conflict("signed authority record has no idempotency-key hash")
                    })?;
                if hash == idempotency_key_hash {
                    return Ok(true);
                }
            }
            if !advanced {
                return Ok(false);
            }
        }
    }
}
