//! Tenant lifecycle.

use super::*;

/// Release only this import's pause, including on early return or unwind.
/// A concurrent suspension and any degraded-authority fence have other owners.
pub(crate) struct ImportPause<'a> {
    jobs: &'a JobManager,
    tenant: String,
}

impl Drop for ImportPause<'_> {
    fn drop(&mut self) {
        self.jobs
            .importing_tenants
            .lock()
            .recover()
            .remove(&self.tenant);
    }
}

impl JobManager {
    /// Fence the tenant and wait, without a bound, until its running step
    /// has ended. Only for callers that hold no lock other work needs.
    pub async fn pause_tenant(&self, tenant: &str) {
        self.fence_tenant(tenant).await;
        while self.tenant_worker_active(tenant) {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    }

    /// Fence the tenant: none of its work is admitted or scheduled from now
    /// on. Returns at once; a step already running ends at its next
    /// checkpoint.
    pub async fn fence_tenant(&self, tenant: &str) {
        let _guard = self.transition_lock.lock().await;
        self.paused_tenants.lock().recover().insert(tenant.into());
        self.park_scheduled_tenant(tenant);
    }

    /// Whether a step of the tenant is running or scheduled to run.
    pub(crate) fn tenant_worker_active(&self, tenant: &str) -> bool {
        let running = self
            .active_jobs
            .lock()
            .recover()
            .executing
            .as_ref()
            .is_some_and(|(owner, _)| owner == tenant);
        running
            || self
                .scheduled
                .lock()
                .recover()
                .iter()
                .any(|(scheduled_tenant, _)| scheduled_tenant == tenant)
    }

    /// Wait for the fenced tenant's running step to end, for at most the
    /// tenant drain timeout. Whether it ended. Callers wait outside the
    /// admission lock.
    pub async fn drain_tenant(&self, tenant: &str) -> bool {
        let timeout =
            std::time::Duration::from_millis(self.tenant_drain_timeout_ms.load(Ordering::Relaxed));
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if !self.tenant_worker_active(tenant) {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    }

    pub fn resume_tenant(&self, tenant: &str) {
        self.paused_tenants.lock().recover().remove(tenant);
    }

    /// Fence a tenant whose durable jobs could not be recovered: nothing of
    /// it is admitted or run, and job health names it, until a recovery
    /// succeeds. The other tenants are not affected.
    pub fn fence_unrecovered(&self, tenant: &str, error: &CogniGraphError) {
        self.unrecovered_tenants
            .lock()
            .recover()
            .insert(tenant.into(), error.to_string());
    }

    /// Lift the fence set by `fence_unrecovered` after a successful recovery.
    /// A suspension stays.
    pub fn lift_recovery_fence(&self, tenant: &str) {
        self.unrecovered_tenants.lock().recover().remove(tenant);
    }

    /// Settle the pause a failed snapshot import set. The import pause is
    /// lifted; the tenant keeps a fence of its own, naming both errors, while
    /// its own promotion authority is degraded. Another tenant's health plays
    /// no part. The fence is set before the pause is lifted, so the tenant is
    /// never briefly open.
    pub fn fence_failed_import(&self, tenant: &str, import: &CogniGraphError, degraded: &str) {
        self.import_fences.lock().recover().insert(
            tenant.into(),
            format!(
                "a snapshot import failed ({import}) while the tenant's promotion authority was degraded ({degraded}); a successful POST /api/admin/promotions/recover lifts this fence"
            ),
        );
    }

    /// Lift the fence set by `fence_failed_import` once promotion recovery
    /// succeeded. A suspension and a recovery fence stay.
    pub fn lift_import_fence(&self, tenant: &str) {
        self.import_fences.lock().recover().remove(tenant);
    }

    /// Drop process-local queue accounting after a tenant store has been
    /// retired. `pause_tenant` must run first so no worker can still commit to
    /// the quarantined store. The paused fence remains until a new tenant
    /// incarnation with the same name is explicitly resumed.
    pub fn retire_tenant(&self, tenant: &str) {
        self.park_scheduled_tenant(tenant);
        {
            let mut active = self.active_jobs.lock().recover();
            active.slots.retain(|(owner, _, _)| owner != tenant);
            active.cancellations.retain(|(owner, _, _)| owner != tenant);
        }
        self.stranded
            .lock()
            .recover()
            .retain(|(owner, _), _| owner != tenant);
        self.forget_bodies(tenant);
        self.collection_errors.lock().recover().remove(tenant);
        self.data_errors.lock().recover().remove(tenant);
        self.unrecovered_tenants.lock().recover().remove(tenant);
        self.import_fences.lock().recover().remove(tenant);
        self.catalog_errors.lock().recover().remove(tenant);
        self.last_reconciliation.lock().recover().remove(tenant);
    }

    pub async fn shutdown(&self) {
        self.begin_shutdown();
        loop {
            let drained = {
                let scheduler = self.scheduler.lock().recover();
                self.scheduled.lock().recover().is_empty()
                    && scheduler.running.is_none()
                    && !scheduler.dispatcher_alive
            };
            if drained {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    }

    pub(crate) fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::Acquire)
    }

    pub fn begin_shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
        let mut scheduler = self.scheduler.lock().recover();
        let queued = scheduler
            .by_tenant
            .values()
            .flat_map(|queue| queue.iter())
            .map(|work| (work.tenant.clone(), work.id.clone()))
            .collect::<Vec<_>>();
        scheduler.by_tenant.clear();
        scheduler.rotation.clear();
        let running = scheduler.running.clone();
        drop(scheduler);
        let mut scheduled = self.scheduled.lock().recover();
        for key in queued {
            if running.as_ref() != Some(&key) {
                scheduled.remove(&key);
            }
        }
    }

    /// Fence an idle tenant for snapshot replacement without disturbing live
    /// work. The transition lock excludes submissions during the scan.
    /// Consumption polls the pause without that lock, so never expose a
    /// speculative pause, even on a failed scan.
    pub async fn pause_tenant_if_idle(
        &self,
        tenant: &str,
        incarnation: &str,
    ) -> Result<Option<ImportPause<'_>>, CogniGraphError> {
        self.ensure_repository(tenant).await?;
        let _guard = self.transition_lock.lock().await;
        #[cfg(test)]
        self.idle_scan.stop_if_armed().await;
        let active = self.list_headers(tenant).await?.into_iter().any(|job| {
            job.tenant == tenant && job.tenant_incarnation == incarnation && !job.status.terminal()
        });
        // A terminal record can still have a scheduled worker. Match the
        // post-import recovery guard before replacing any data.
        if active
            || self.tenant_worker_active(tenant)
            || self.paused_tenants.lock().recover().contains(tenant)
            || !self
                .importing_tenants
                .lock()
                .recover()
                .insert(tenant.into())
        {
            return Ok(None);
        }
        Ok(Some(ImportPause {
            jobs: self,
            tenant: tenant.into(),
        }))
    }
}
