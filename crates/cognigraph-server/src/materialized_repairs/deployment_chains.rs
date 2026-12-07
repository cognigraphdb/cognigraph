//! Deployment chains.

use super::*;

impl PromotionManager {
    pub(super) async fn all_deployment_decisions_locked(
        &self,
        tenant: &str,
        incarnation: &str,
    ) -> Result<Vec<SemanticRepairDeploymentDecision>, CogniGraphError> {
        let prefix = scoped_key(tenant, incarnation, "m26d", "");
        let keys = self
            .scoped_record_keys(
                SEMANTIC_REPAIR_DEPLOYMENT_DECISIONS_COLLECTION,
                &prefix,
                None,
                MAX_M26_DEPLOYMENT_DECISIONS_PER_TENANT + 1,
            )
            .await?;
        if keys.len() > MAX_M26_DEPLOYMENT_DECISIONS_PER_TENANT {
            return Err(conflict(
                "M26 tenant deployment-decision safety bound is exceeded",
            ));
        }
        let mut records = Vec::with_capacity(keys.len());
        for key in keys {
            records.push(
                self.get_authority_raw::<SemanticRepairDeploymentDecision>(
                    tenant,
                    SEMANTIC_REPAIR_DEPLOYMENT_DECISIONS_COLLECTION,
                    &key,
                )
                .await?
                .ok_or_else(|| conflict("M26 deployment decision vanished during validation"))?,
            );
        }
        Ok(records)
    }

    /// The tenant's deployment chains, validated in full the first time and
    /// then remembered until a governed write in the tenant (see
    /// `promotions/validated_state.rs`). Status and recovery validate in
    /// full instead.
    pub(super) async fn current_deployment_chains_locked(
        &self,
        tenant: &str,
        incarnation: &str,
    ) -> Result<Arc<crate::promotions::DeploymentChains>, CogniGraphError> {
        if let Some(chains) = self.validated.deployment_chains(tenant, incarnation) {
            return Ok(chains);
        }
        let at = self.validated.epoch(tenant);
        let chains = Arc::new(
            self.validated_deployment_chains_locked(tenant, incarnation)
                .await?,
        );
        self.validated
            .remember_deployment_chains(tenant, at, incarnation, chains.clone());
        Ok(chains)
    }

    /// Validate every deployment decision of the tenant and its chains. One
    /// call reads and validates each generation, promotion decision and
    /// evidence record once (`promotions/authority_memo.rs`).
    pub(super) async fn validated_deployment_chains_locked(
        &self,
        tenant: &str,
        incarnation: &str,
    ) -> Result<BTreeMap<String, Vec<SemanticRepairDeploymentDecision>>, CogniGraphError> {
        crate::promotions::with_authority_memo(
            self.validate_deployment_chains_locked(tenant, incarnation),
        )
        .await
    }

    async fn validate_deployment_chains_locked(
        &self,
        tenant: &str,
        incarnation: &str,
    ) -> Result<BTreeMap<String, Vec<SemanticRepairDeploymentDecision>>, CogniGraphError> {
        let records = self
            .all_deployment_decisions_locked(tenant, incarnation)
            .await?;
        let mut chains = BTreeMap::<String, Vec<SemanticRepairDeploymentDecision>>::new();
        for record in records {
            self.validate_stored_deployment_decision(&record, tenant, incarnation)
                .await?;
            chains
                .entry(record.space_type.clone())
                .or_default()
                .push(record);
        }
        validate_deployment_chain_capacities(
            chains
                .iter()
                .map(|(space_type, chain)| (space_type.as_str(), chain.len())),
        )
        .map_err(|violation| match violation {
            DeploymentChainCapacityViolation::SpaceCount => {
                conflict("M26 deployment space safety bound is exceeded")
            }
            DeploymentChainCapacityViolation::DecisionCount => {
                conflict("M26 deployment decision quota is exceeded")
            }
        })?;
        for chain in chains.values_mut() {
            validate_deployment_chain(chain)?;
        }
        Ok(chains)
    }

    pub(super) fn deployment_head_from_decision(
        &self,
        decision: &SemanticRepairDeploymentDecision,
    ) -> Result<SemanticRepairDeploymentHead, CogniGraphError> {
        let mut head = SemanticRepairDeploymentHead {
            key: deployment_head_key(
                &decision.tenant,
                &decision.tenant_incarnation,
                &decision.space_type,
            )?,
            schema_version: MATERIALIZATION_RECORD_SCHEMA_VERSION,
            digest_algorithm: DIGEST_ALGORITHM.into(),
            tenant: decision.tenant.clone(),
            tenant_incarnation: decision.tenant_incarnation.clone(),
            space_type: decision.space_type.clone(),
            applied_deployment_decision_id: decision.deployment_decision_id.clone(),
            selection: decision.resulting_selection.clone(),
            updated_at_ms: decision.created_at_ms,
            projection_digest: String::new(),
        };
        head.projection_digest = record_digest(&head, "projection_digest")?;
        Ok(head)
    }
}
