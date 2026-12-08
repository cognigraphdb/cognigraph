//! Policy binding.

use super::*;

impl PromotionManager {
    pub async fn validate_policy_binding_active(
        &self,
        tenant: &str,
        incarnation: &str,
        target: &PromotionTarget,
        policy: &ResolvedPromotionPolicy,
        binding: &PolicyGovernanceBinding,
    ) -> Result<Option<AuthorityGeneration>, CogniGraphError> {
        self.ensure_governance_repository(tenant).await?;
        let _guard = self.transition_lock.lock(tenant).await;
        self.validate_policy_binding_locked(
            tenant,
            incarnation,
            target,
            policy,
            binding,
            self.accepted_now(),
        )
        .await
    }

    pub(crate) async fn validate_policy_binding_locked(
        &self,
        tenant: &str,
        incarnation: &str,
        target: &PromotionTarget,
        policy: &ResolvedPromotionPolicy,
        binding: &PolicyGovernanceBinding,
        at_ms: u64,
    ) -> Result<Option<AuthorityGeneration>, CogniGraphError> {
        self.validate_policy_binding_for(
            tenant,
            incarnation,
            target,
            policy,
            binding,
            KeyUse::ActiveAt(at_ms),
        )
        .await
    }

    /// The binding matches its signed revision and approval, whose author
    /// and approver keys are usable as `key_use` asks. Returns the oldest
    /// authority generation the revision accepts, when it pins one; the
    /// approval signs the revision digest, so it pins that floor too.
    pub(crate) async fn validate_policy_binding_for(
        &self,
        tenant: &str,
        incarnation: &str,
        target: &PromotionTarget,
        policy: &ResolvedPromotionPolicy,
        binding: &PolicyGovernanceBinding,
        key_use: KeyUse,
    ) -> Result<Option<AuthorityGeneration>, CogniGraphError> {
        binding.validate()?;
        let root = self.root_key()?;
        if binding.root_key_id != root.key_id {
            return Err(conflict("policy binding names another governance root"));
        }
        let revision = self
            .get_policy_locked(tenant, incarnation, &binding.policy_revision_id)
            .await?;
        let approval = self
            .get_approval_locked(tenant, incarnation, &binding.approval_id)
            .await?;
        if revision.policy_revision_digest != binding.policy_revision_digest
            || revision.resolved_policy_digest != binding.resolved_policy_digest
            || revision.resolved_policy != *policy
            || revision.target != *target
            || revision.author_registration_id != binding.author_registration_id
            || revision.author_registration_digest != binding.author_registration_digest
            || revision.author_principal_id != binding.author_principal_id
            || approval.approval_digest != binding.approval_digest
            || approval.policy_revision_id != revision.policy_revision_id
            || approval.policy_revision_digest != revision.policy_revision_digest
            || approval.approver_registration_id != binding.approver_registration_id
            || approval.approver_registration_digest != binding.approver_registration_digest
            || approval.approver_principal_id != binding.approver_principal_id
        {
            return Err(conflict(
                "promotion context governance binding does not match signed authority",
            ));
        }
        let (crate::governance::KeyUse::ActiveAt(at_ms)
        | crate::governance::KeyUse::AcceptedAt(at_ms)) = key_use;
        crate::promotions::require_clock_at_least(
            "signed policy revision",
            revision.created_at_ms,
            at_ms,
        )?;
        crate::promotions::require_clock_at_least(
            "policy approval",
            approval.approved_at_ms,
            at_ms,
        )?;
        self.require_key_locked(
            tenant,
            incarnation,
            &binding.author_registration_id,
            KeyPurpose::PolicyAuthor,
            key_use,
        )
        .await?;
        self.require_key_locked(
            tenant,
            incarnation,
            &binding.approver_registration_id,
            KeyPurpose::PolicyApprover,
            key_use,
        )
        .await?;
        Ok(revision.minimum_authority_generation)
    }

    pub async fn policy_binding(
        &self,
        tenant: &str,
        incarnation: &str,
        approval_id: &str,
    ) -> Result<PolicyGovernanceBinding, CogniGraphError> {
        self.ensure_governance_repository(tenant).await?;
        let _guard = self.transition_lock.lock(tenant).await;
        let approval = self
            .get_approval_locked(tenant, incarnation, approval_id)
            .await?;
        let revision = self
            .get_policy_locked(tenant, incarnation, &approval.policy_revision_id)
            .await?;
        let root = self.root_key()?;
        let target = revision.target.clone();
        let resolved_policy = revision.resolved_policy.clone();
        let binding = PolicyGovernanceBinding {
            root_key_id: root.key_id,
            author_registration_id: revision.author_registration_id,
            author_registration_digest: revision.author_registration_digest,
            policy_revision_id: revision.policy_revision_id,
            policy_revision_digest: revision.policy_revision_digest,
            resolved_policy_digest: revision.resolved_policy_digest,
            approval_id: approval.approval_id,
            approval_digest: approval.approval_digest,
            approver_registration_id: approval.approver_registration_id,
            approver_registration_digest: approval.approver_registration_digest,
            author_principal_id: revision.author_principal_id,
            approver_principal_id: approval.approver_principal_id,
        };
        self.validate_policy_binding_locked(
            tenant,
            incarnation,
            &target,
            &resolved_policy,
            &binding,
            self.accepted_now(),
        )
        .await?;
        Ok(binding)
    }
}
