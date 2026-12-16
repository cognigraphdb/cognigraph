//! Repository.

use super::*;

impl PromotionManager {
    pub(super) async fn authoritative_evaluation_source(
        &self,
        tenant: &str,
        incarnation: &str,
        id: &str,
    ) -> Result<PromotionEvaluationSource, CogniGraphError> {
        match self
            .jobs
            .checked_promotion_evaluation_source(tenant, incarnation, id)
            .await
        {
            Ok(source) => Ok(source),
            // Only damage fences: a failed read says nothing about the record,
            // and a job that cannot be promoted is the caller's mistake.
            Err(EvaluationSourceError::Damaged(error)) => {
                self.record_error(tenant, error.to_string());
                Err(error)
            }
            Err(EvaluationSourceError::Store(error) | EvaluationSourceError::Refused(error)) => {
                Err(error)
            }
        }
    }

    pub(crate) async fn ensure_repository(&self, tenant: &str) -> Result<(), CogniGraphError> {
        for collection in [EVIDENCE_COLLECTION, DECISIONS_COLLECTION, HEADS_COLLECTION] {
            if let Err(error) = self
                .backend
                .ensure_collection(collection, CollectionType::Document)
                .await
            {
                self.record_integrity_failure(
                    tenant,
                    &error,
                    format!("repository initialization failed: {error}"),
                );
                return Err(error);
            }
        }
        if let Err(error) = self
            .backend
            .ensure_index(
                DECISIONS_COLLECTION,
                &IndexDef {
                    index_type: IndexType::Persistent,
                    fields: vec![
                        "tenant".into(),
                        "tenant_incarnation".into(),
                        "target.space_type".into(),
                        "target.channel".into(),
                    ],
                    unique: false,
                    sparse: false,
                    name: Some("idx_cognigraph_promotion_target".into()),
                },
            )
            .await
        {
            self.record_integrity_failure(
                tenant,
                &error,
                format!("repository index initialization failed: {error}"),
            );
            return Err(error);
        }
        Ok(())
    }
}
