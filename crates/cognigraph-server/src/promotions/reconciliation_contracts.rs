//! Reconciliation contracts.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReconcileRequest {
    pub target: PromotionTarget,
    #[serde(default)]
    pub dry_run: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconcileResult {
    pub target: PromotionTarget,
    pub dry_run: bool,
    pub decisions_scanned: usize,
    /// Rejections and blocked promotions of the target (not part of the
    /// public answer).
    #[serde(skip)]
    pub non_actionable_scanned: usize,
    /// Evidence bundles of the target that hold a rejection (not part of
    /// the public answer). A rejection is final for its bundle.
    #[serde(skip)]
    pub rejected_evidence_ids: BTreeSet<String>,
    pub head_changed: bool,
    pub head: Option<PromotionHead>,
}
impl ReconcileResult {
    pub fn public_value(&self) -> Result<Value, CogniGraphError> {
        let mut value = serde_json::to_value(self)?;
        if let Some(head) = value.get_mut("head").and_then(Value::as_object_mut) {
            head.remove("_key");
        }
        Ok(value)
    }
}
