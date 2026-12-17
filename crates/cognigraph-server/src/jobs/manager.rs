//! Manager.

use super::*;

/// Capacity and activity must be observed together. A local cancellation
/// can precede reconstruction of its slot after a failed startup recovery.
#[derive(Default)]
pub(super) struct ActiveJobs {
    pub(super) slots: HashSet<(String, String, String)>,
    pub(super) cancellations: HashSet<(String, String, String)>,
    pub(super) executing: Option<(String, String)>,
}

impl ActiveJobs {
    fn counts(&self) -> [usize; 3] {
        let mut queued = 0;
        let mut running = 0;
        for key in self.slots.difference(&self.cancellations) {
            if self
                .executing
                .as_ref()
                .is_some_and(|(tenant, id)| tenant == &key.0 && id == &key.2)
            {
                running += 1;
            } else {
                queued += 1;
            }
        }
        [queued, running, self.cancellations.len()]
    }
}

pub(super) struct StrandedJobState {
    pub(super) failure: Option<String>,
    pub(super) panicked: bool,
}

pub struct JobManager {
    #[cfg(test)]
    pub(crate) claimed: super::test_controls::Gate,
    #[cfg(test)]
    pub(crate) cleanup: super::test_controls::Gate,
    #[cfg(test)]
    pub(crate) handoff: super::test_controls::Gate,
    #[cfg(test)]
    pub(crate) idle_scan: super::test_controls::Gate,
    pub(super) raw_backend: Arc<dyn GraphBackend>,
    pub(super) transition_lock: AsyncMutex<()>,
    pub(super) scheduler: Mutex<FairQueue>,
    pub(super) scheduled: Mutex<HashSet<(String, String)>>,
    pub(super) active_jobs: Mutex<ActiveJobs>,
    pub(super) importing_tenants: Mutex<HashSet<String>>,
    pub(super) paused_tenants: Mutex<HashSet<String>>,
    /// Tenants whose durable jobs could not be recovered, with the error.
    /// Fenced like a paused tenant, but lifted only by a successful
    /// recovery, so lifting it never resumes a suspended tenant.
    pub(super) unrecovered_tenants: Mutex<HashMap<String, String>>,
    /// Tenants whose snapshot import failed while their own promotion
    /// authority was degraded, with the reason queue status reports.
    pub(super) import_fences: Mutex<HashMap<String, String>>,
    /// Bodies of recently stepped jobs, newest last, keyed by tenant and id.
    pub(super) step_bodies: Mutex<VecDeque<(String, String, Arc<JobBody>)>>,
    pub(super) shutting_down: AtomicBool,
    pub(super) batch_size: AtomicUsize,
    /// Documents per checkpoint of the model-bound kinds (`construct.draft`,
    /// `sideviews.generate`), frozen into each job at submission.
    pub(super) model_batch_size: AtomicUsize,
    /// How long tenant suspension and deletion wait, outside the admission
    /// lock, for a running step of the tenant to end.
    pub(super) tenant_drain_timeout_ms: AtomicU64,
    pub(super) max_active_total: AtomicUsize,
    pub(super) max_active_per_tenant: AtomicUsize,
    pub(super) retention_secs: AtomicU64,
    pub(super) archive_batch_size: AtomicUsize,
    pub(super) metrics: JobMetrics,
    pub(super) collection_errors: Mutex<HashMap<String, String>>,
    pub(super) data_errors: Mutex<HashMap<String, String>>,
    pub(super) catalog_errors: Mutex<HashMap<String, String>>,
    pub(super) last_reconciliation: Mutex<HashMap<String, ReconcileResult>>,
    /// Jobs whose failure or requeue could not be written, keyed by tenant
    /// and id; `Some` carries the failure message to record.
    pub(super) stranded: Mutex<HashMap<(String, String), StrandedJobState>>,
    #[cfg(test)]
    pub(super) injected_write_faults: Mutex<Option<(Vec<JobStatus>, usize)>>,
    #[cfg(test)]
    pub(super) failure_write_attempts: AtomicUsize,
    #[cfg(test)]
    pub(super) worker_claims_paused: AtomicBool,
    #[cfg(test)]
    pub(super) panic_next_worker: AtomicBool,
    #[cfg(test)]
    pub(super) admission_reservations_paused: AtomicBool,
    #[cfg(test)]
    pub(super) admission_waiting: AtomicBool,
    #[cfg(test)]
    pub(super) cleanup_delay_ms: AtomicU64,
    #[cfg(test)]
    pub(super) artifact_consumption_delay_ms: AtomicU64,
    #[cfg(test)]
    pub(super) artifact_consumption_started: AtomicBool,
    /// Hold the next batch checkpoint until the test releases it.
    #[cfg(test)]
    pub(super) checkpoint_hold: AtomicBool,
    #[cfg(test)]
    pub(super) checkpoint_reached: tokio::sync::Notify,
    #[cfg(test)]
    pub(super) checkpoint_release: tokio::sync::Notify,
}

impl JobManager {
    pub fn new(raw_backend: Arc<dyn GraphBackend>, batch_size: usize) -> Self {
        Self {
            #[cfg(test)]
            claimed: Default::default(),
            #[cfg(test)]
            cleanup: Default::default(),
            #[cfg(test)]
            handoff: Default::default(),
            #[cfg(test)]
            idle_scan: Default::default(),
            raw_backend,
            transition_lock: AsyncMutex::new(()),
            scheduler: Mutex::new(FairQueue::default()),
            scheduled: Mutex::new(HashSet::new()),
            active_jobs: Mutex::new(ActiveJobs::default()),
            importing_tenants: Mutex::new(HashSet::new()),
            paused_tenants: Mutex::new(HashSet::new()),
            unrecovered_tenants: Mutex::new(HashMap::new()),
            import_fences: Mutex::new(HashMap::new()),
            step_bodies: Mutex::new(VecDeque::new()),
            shutting_down: AtomicBool::new(false),
            batch_size: AtomicUsize::new(batch_size.max(1)),
            model_batch_size: AtomicUsize::new(1),
            tenant_drain_timeout_ms: AtomicU64::new(30_000),
            max_active_total: AtomicUsize::new(1_000),
            max_active_per_tenant: AtomicUsize::new(100),
            retention_secs: AtomicU64::new(30 * 24 * 60 * 60),
            archive_batch_size: AtomicUsize::new(100),
            metrics: JobMetrics::default(),
            collection_errors: Mutex::new(HashMap::new()),
            data_errors: Mutex::new(HashMap::new()),
            catalog_errors: Mutex::new(HashMap::new()),
            last_reconciliation: Mutex::new(HashMap::new()),
            stranded: Mutex::new(HashMap::new()),
            #[cfg(test)]
            injected_write_faults: Mutex::new(None),
            #[cfg(test)]
            failure_write_attempts: AtomicUsize::new(0),
            #[cfg(test)]
            worker_claims_paused: AtomicBool::new(false),
            #[cfg(test)]
            panic_next_worker: AtomicBool::new(false),
            #[cfg(test)]
            admission_reservations_paused: AtomicBool::new(false),
            #[cfg(test)]
            admission_waiting: AtomicBool::new(false),
            #[cfg(test)]
            cleanup_delay_ms: AtomicU64::new(0),
            #[cfg(test)]
            artifact_consumption_delay_ms: AtomicU64::new(0),
            #[cfg(test)]
            artifact_consumption_started: AtomicBool::new(false),
            #[cfg(test)]
            checkpoint_hold: AtomicBool::new(false),
            #[cfg(test)]
            checkpoint_reached: tokio::sync::Notify::new(),
            #[cfg(test)]
            checkpoint_release: tokio::sync::Notify::new(),
        }
    }

    pub fn set_batch_size(&self, batch_size: usize) {
        self.batch_size.store(batch_size.max(1), Ordering::Relaxed);
    }

    pub fn set_model_batch_size(&self, batch_size: usize) {
        self.model_batch_size
            .store(batch_size.max(1), Ordering::Relaxed);
    }

    /// The batch size a job of `kind` freezes at submission.
    pub(crate) fn batch_size_for(&self, kind: JobKind) -> usize {
        match kind {
            JobKind::ConstructDraft | JobKind::SideviewsGenerate => {
                self.model_batch_size.load(Ordering::Relaxed)
            }
            _ => self.batch_size.load(Ordering::Relaxed),
        }
    }

    pub fn set_tenant_drain_timeout(&self, timeout: std::time::Duration) {
        self.tenant_drain_timeout_ms.store(
            u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    pub fn configure_governance(
        &self,
        max_active_total: usize,
        max_active_per_tenant: usize,
        retention_secs: u64,
        archive_batch_size: usize,
    ) {
        self.max_active_total
            .store(max_active_total.max(1), Ordering::Relaxed);
        self.max_active_per_tenant
            .store(max_active_per_tenant.max(1), Ordering::Relaxed);
        self.retention_secs.store(retention_secs, Ordering::Relaxed);
        self.archive_batch_size.store(
            archive_batch_size.clamp(1, MAX_JOB_OPERATOR_BATCH),
            Ordering::Relaxed,
        );
    }

    pub fn max_active_per_tenant(&self) -> usize {
        self.max_active_per_tenant.load(Ordering::Relaxed)
    }

    /// Merge tenant quota policy under the same barrier as final job
    /// admission. A successful lowering therefore linearizes either before a
    /// candidate reservation (which must observe it) or after an already
    /// accepted durable job; it can never be bypassed by a cached limit.
    pub async fn merge_tenant_quotas(
        &self,
        auth: &AuthProvider,
        tenant: &str,
        update: &serde_json::Map<String, Value>,
    ) -> Result<Tenant, CogniGraphError> {
        let _guard = self.transition_lock.lock().await;
        let current =
            auth.get_tenant(tenant)
                .await?
                .ok_or_else(|| CogniGraphError::DocumentNotFound {
                    collection: "tenants".into(),
                    key: tenant.into(),
                })?;
        let mut merged = current
            .quotas
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();
        for (key, value) in update {
            if value.is_null() {
                merged.remove(key);
            } else {
                merged.insert(key.clone(), value.clone());
            }
        }
        if let Some(value) = merged.get("max_active_jobs") {
            let limit = value.as_u64().ok_or_else(|| {
                CogniGraphError::ValidationError(
                    "quota `max_active_jobs` must be a non-negative integer".into(),
                )
            })?;
            let host_limit = self.max_active_per_tenant.load(Ordering::Relaxed) as u64;
            if limit > host_limit {
                return Err(CogniGraphError::ValidationError(format!(
                    "quota `max_active_jobs` cannot exceed host limit {host_limit}"
                )));
            }
        }
        let quotas = (!merged.is_empty()).then_some(Value::Object(merged));
        auth.set_tenant_quotas(tenant, quotas).await
    }

    pub fn metrics_text(&self) -> String {
        let scheduler = self.scheduler.lock().recover();
        let ready_tenants = scheduler.rotation.len();
        let scheduled = self.scheduled.lock().recover().len();
        drop(scheduler);
        let active = self.active_jobs.lock().recover().counts();
        self.metrics.render(active, scheduled, ready_tenants)
    }

    pub fn health(&self) -> Result<(), String> {
        let mut errors = self
            .collection_errors
            .lock()
            .recover()
            .iter()
            .map(|(tenant, error)| format!("tenant `{tenant}` collection: {error}"))
            .collect::<Vec<_>>();
        errors.extend(
            self.data_errors
                .lock()
                .recover()
                .iter()
                .map(|(tenant, error)| format!("tenant `{tenant}` data: {error}")),
        );
        errors.extend(
            self.stranded.lock().recover().iter()
                .filter(|(_, state)| state.panicked)
                .map(|((tenant, id), _)| format!("tenant `{tenant}` job `{id}` could not be updated after a panic; see the server log")),
        );
        errors.extend(
            self.unrecovered_tenants
                .lock()
                .recover()
                .iter()
                .map(|(tenant, error)| format!("tenant `{tenant}` recovery: {error}")),
        );
        errors.extend(
            self.catalog_errors
                .lock()
                .recover()
                .iter()
                .map(|(tenant, error)| format!("tenant `{tenant}` catalog: {error}")),
        );
        if errors.is_empty() {
            Ok(())
        } else {
            errors.sort();
            Err(errors.join("; "))
        }
    }
}
