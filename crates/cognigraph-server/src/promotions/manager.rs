//! Manager.

use super::*;

#[derive(Debug, Clone, Serialize)]
pub struct PromotionMutation<T> {
    pub record: T,
    pub replayed: bool,
    pub head_changed: bool,
}
#[derive(Debug, Clone, Serialize)]
pub struct PromotionPage<T> {
    pub records: Vec<T>,
    pub next_cursor: Option<String>,
}
#[derive(Default)]
pub(crate) struct PromotionMetrics {
    pub(super) evidence_created: AtomicU64,
    pub(super) evidence_replayed: AtomicU64,
    pub(super) decisions_created: AtomicU64,
    pub(super) decisions_replayed: AtomicU64,
    pub(super) blocked: AtomicU64,
    pub(super) reconciliations: AtomicU64,
    pub(super) repairs: AtomicU64,
    pub(super) conflicts: AtomicU64,
    pub(super) m26_generations_created: AtomicU64,
    pub(super) m26_generation_replays: AtomicU64,
    pub(super) m26_deployments_created: AtomicU64,
    pub(super) m26_deployment_replays: AtomicU64,
    pub(super) m26_reconciliations: AtomicU64,
    pub(super) m26_repairs: AtomicU64,
    /// Stored M26 deployment decisions validated (read cost, tests).
    pub(crate) m26_deployment_validations: AtomicU64,
    /// Stored M26 generations validated (read cost, tests).
    pub(crate) m26_generation_validations: AtomicU64,
    /// Promotion evidence records read from the store (read cost, tests).
    pub(super) evidence_loads: AtomicU64,
    /// Promotion decisions read from the store (read cost, tests).
    pub(super) decision_loads: AtomicU64,
}
/// Singleton M18 control-plane repository. The transition locks are per
/// tenant and process-local: CogniGraph does not claim multi-writer/HA
/// coordination.
pub struct PromotionManager {
    pub(crate) backend: Arc<dyn GraphBackend>,
    pub(crate) jobs: Arc<JobManager>,
    pub(crate) transition_lock: TenantLocks,
    /// What this process has validated of each tenant's governed history
    /// (see `validated_state.rs`).
    pub(crate) validated: ValidatedState,
    pub(crate) paused_tenants: Mutex<HashSet<String>>,
    pub(crate) errors: Mutex<HashMap<String, String>>,
    /// Tenants whose latch entry in `errors` was set by a committed decision
    /// whose head could not be written, with that head's key. A successful
    /// reconciliation of the same head clears the entry.
    pub(crate) head_projection_failures: Mutex<HashMap<String, String>>,
    pub(crate) governance_root: std::sync::RwLock<Option<cognigraph_governance::VerificationKey>>,
    /// Whether snapshot import may introduce unsigned M18 promotion records.
    /// Off unless the operator switches legacy restore on.
    pub(crate) legacy_promotion_import: std::sync::atomic::AtomicBool,
    pub(crate) metrics: PromotionMetrics,
    /// Signed payloads verified in this process (see `verified.rs`).
    pub(crate) verified: VerifiedPayloads,
    /// Summaries of attestations verified in this process, by record key,
    /// so a listing need not load their manifests.
    pub(crate) attestation_summaries:
        Mutex<crate::artifact_attestations::VerifiedAttestationSummaries>,
    /// Canonical sizes of repair candidates verified in this process.
    pub(crate) candidate_sizes: Mutex<VerifiedSizes>,
    /// The time stamped on accepted records (see `acceptance_clock.rs`).
    pub(crate) clock: AcceptanceClock,
}

impl PromotionManager {
    pub fn new(backend: Arc<dyn GraphBackend>, jobs: Arc<JobManager>) -> Self {
        Self {
            backend,
            jobs,
            transition_lock: TenantLocks::default(),
            validated: ValidatedState::default(),
            paused_tenants: Mutex::new(HashSet::new()),
            errors: Mutex::new(HashMap::new()),
            head_projection_failures: Mutex::new(HashMap::new()),
            governance_root: std::sync::RwLock::new(None),
            legacy_promotion_import: std::sync::atomic::AtomicBool::new(false),
            metrics: PromotionMetrics::default(),
            verified: VerifiedPayloads::default(),
            attestation_summaries: Mutex::default(),
            candidate_sizes: Mutex::default(),
            clock: AcceptanceClock::default(),
        }
    }

    /// The acceptance time for a record admitted now.
    pub(crate) fn accepted_now(&self) -> u64 {
        self.clock.now()
    }

    /// Allow or forbid snapshot import of unsigned M18 promotion evidence and
    /// decisions that the store does not already hold. Forbidden by default:
    /// the records carry no signature, so accepting them from a snapshot
    /// would let a tenant Admin create promotion authority.
    pub fn configure_legacy_promotion_import(&self, allowed: bool) {
        self.legacy_promotion_import
            .store(allowed, Ordering::Relaxed);
    }

    pub fn health(&self) -> Result<(), String> {
        let mut errors = self
            .errors
            .lock()
            .recover()
            .iter()
            .map(|(tenant, error)| format!("tenant `{tenant}`: {error}"))
            .collect::<Vec<_>>();
        if errors.is_empty() {
            Ok(())
        } else {
            errors.sort();
            Err(errors.join("; "))
        }
    }

    pub fn retire_tenant(&self, tenant: &str) {
        // Clearing the latch also drops what was validated for the tenant.
        self.clear_latch(tenant);
        self.transition_lock.forget(tenant);
    }

    /// Fence new promotion mutations and drain any request that entered before
    /// tenant suspension. The fence remains set until explicit recovery and
    /// resume, including across store quarantine and same-name recreation.
    pub async fn pause_tenant(&self, tenant: &str) {
        let _guard = self.transition_lock.lock(tenant).await;
        self.paused_tenants.lock().recover().insert(tenant.into());
    }

    pub fn resume_tenant(&self, tenant: &str) {
        self.paused_tenants.lock().recover().remove(tenant);
    }

    pub fn metrics_text(&self) -> String {
        format!(
            "# HELP cognigraph_promotion_evidence_total Immutable M18 evidence bundles created\n\
         # TYPE cognigraph_promotion_evidence_total counter\n\
         cognigraph_promotion_evidence_total {}\n\
         # HELP cognigraph_promotion_evidence_replays_total Idempotent evidence replays\n\
         # TYPE cognigraph_promotion_evidence_replays_total counter\n\
         cognigraph_promotion_evidence_replays_total {}\n\
         # HELP cognigraph_promotion_decisions_total Immutable M18 decisions created\n\
         # TYPE cognigraph_promotion_decisions_total counter\n\
         cognigraph_promotion_decisions_total {}\n\
         # HELP cognigraph_promotion_decision_replays_total Idempotent decision replays\n\
         # TYPE cognigraph_promotion_decision_replays_total counter\n\
         cognigraph_promotion_decision_replays_total {}\n\
         # HELP cognigraph_promotion_blocked_total Promotion attempts blocked by gates\n\
         # TYPE cognigraph_promotion_blocked_total counter\n\
         cognigraph_promotion_blocked_total {}\n\
         # HELP cognigraph_promotion_reconciliations_total Promotion-head reconciliation passes\n\
         # TYPE cognigraph_promotion_reconciliations_total counter\n\
         cognigraph_promotion_reconciliations_total {}\n\
         # HELP cognigraph_promotion_repairs_total Derived promotion heads repaired\n\
         # TYPE cognigraph_promotion_repairs_total counter\n\
         cognigraph_promotion_repairs_total {}\n\
         # HELP cognigraph_promotion_conflicts_total M18 idempotency or head conflicts\n\
         # TYPE cognigraph_promotion_conflicts_total counter\n\
         cognigraph_promotion_conflicts_total {}\n\
         # HELP cognigraph_semantic_repair_generations_total Immutable M26 generations created\n\
         # TYPE cognigraph_semantic_repair_generations_total counter\n\
         cognigraph_semantic_repair_generations_total {}\n\
         # HELP cognigraph_semantic_repair_generation_replays_total Idempotent M26 generation replays\n\
         # TYPE cognigraph_semantic_repair_generation_replays_total counter\n\
         cognigraph_semantic_repair_generation_replays_total {}\n\
         # HELP cognigraph_semantic_repair_deployments_total Signed M26 deployments created\n\
         # TYPE cognigraph_semantic_repair_deployments_total counter\n\
         cognigraph_semantic_repair_deployments_total {}\n\
         # HELP cognigraph_semantic_repair_deployment_replays_total Idempotent M26 deployment replays\n\
         # TYPE cognigraph_semantic_repair_deployment_replays_total counter\n\
         cognigraph_semantic_repair_deployment_replays_total {}\n\
         # HELP cognigraph_semantic_repair_reconciliations_total M26 full validation and recovery passes\n\
         # TYPE cognigraph_semantic_repair_reconciliations_total counter\n\
         cognigraph_semantic_repair_reconciliations_total {}\n\
         # HELP cognigraph_semantic_repair_repairs_total M26 derived heads or targets repaired\n\
         # TYPE cognigraph_semantic_repair_repairs_total counter\n\
         cognigraph_semantic_repair_repairs_total {}\n",
            self.metrics.evidence_created.load(Ordering::Relaxed),
            self.metrics.evidence_replayed.load(Ordering::Relaxed),
            self.metrics.decisions_created.load(Ordering::Relaxed),
            self.metrics.decisions_replayed.load(Ordering::Relaxed),
            self.metrics.blocked.load(Ordering::Relaxed),
            self.metrics.reconciliations.load(Ordering::Relaxed),
            self.metrics.repairs.load(Ordering::Relaxed),
            self.metrics.conflicts.load(Ordering::Relaxed),
            self.metrics.m26_generations_created.load(Ordering::Relaxed),
            self.metrics.m26_generation_replays.load(Ordering::Relaxed),
            self.metrics.m26_deployments_created.load(Ordering::Relaxed),
            self.metrics.m26_deployment_replays.load(Ordering::Relaxed),
            self.metrics.m26_reconciliations.load(Ordering::Relaxed),
            self.metrics.m26_repairs.load(Ordering::Relaxed),
        )
    }

    pub(crate) fn record_m26_generation(&self, replayed: bool) {
        let counter = if replayed {
            &self.metrics.m26_generation_replays
        } else {
            &self.metrics.m26_generations_created
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_m26_deployment(&self, replayed: bool) {
        let counter = if replayed {
            &self.metrics.m26_deployment_replays
        } else {
            &self.metrics.m26_deployments_created
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_m26_reconciliation(&self, repaired: usize) {
        self.metrics
            .m26_reconciliations
            .fetch_add(1, Ordering::Relaxed);
        self.metrics
            .m26_repairs
            .fetch_add(repaired as u64, Ordering::Relaxed);
    }
}
