//! Recovery.

use super::*;

/// A busy worker is transient. A failed validation, including a document
/// conflict, is a real recovery failure and must still fence the tenant.
pub(crate) enum JobRecovery {
    Busy,
    Complete {
        count: usize,
        marker: Result<(), CogniGraphError>,
    },
}

impl JobManager {
    /// Recover the tenant's jobs and, when none is left to run, clear its
    /// pending-work marker. A submission and a retry mark the tenant and
    /// write their record under the transition lock, so the count and the
    /// clear share one hold of it: no job can be admitted between them and
    /// lose its marker. Returns the recovered job count, and apart from it
    /// whether the marker could be cleared.
    pub async fn recover_tenant_and_marker(
        self: &Arc<Self>,
        state: AppState,
        tenant: String,
        incarnation: String,
    ) -> Result<JobRecovery, CogniGraphError> {
        self.reconcile_fully(&tenant, &incarnation).await?;
        self.ensure_repository(&tenant).await?;
        let _guard = self.transition_lock.lock().await;
        if self.tenant_worker_active(&tenant) {
            return Ok(JobRecovery::Busy);
        }
        let recovered = self
            .recover_tenant_locked(&state, &tenant, &incarnation, false)
            .await?;
        let marker = match recovered {
            0 => crate::tenancy::clear_pending_work(&state, &tenant).await,
            _ => Ok(()),
        };
        Ok(JobRecovery::Complete {
            count: recovered,
            marker,
        })
    }

    /// Rebuild the tenant's derived queue state while it remains fenced, then
    /// resume admissions and scheduling atomically under the transition lock.
    pub async fn resume_and_recover(
        self: &Arc<Self>,
        state: AppState,
        tenant: String,
        incarnation: String,
    ) -> Result<usize, CogniGraphError> {
        self.rebuild_queue(&state, &tenant, &incarnation, true)
            .await
    }

    /// Import admits only terminal jobs. Its own scoped pause stays in
    /// force during reconciliation and never lifts a concurrent suspension.
    pub(crate) async fn recover_after_import(
        self: &Arc<Self>,
        state: &AppState,
        tenant: &str,
        incarnation: &str,
    ) -> Result<(), CogniGraphError> {
        self.rebuild_queue(state, tenant, incarnation, false)
            .await?;
        self.lift_import_fence(tenant);
        Ok(())
    }

    async fn rebuild_queue(
        self: &Arc<Self>,
        state: &AppState,
        tenant: &str,
        incarnation: &str,
        resume: bool,
    ) -> Result<usize, CogniGraphError> {
        self.reconcile_fully(tenant, incarnation).await?;
        self.ensure_repository(tenant).await?;
        let _guard = self.transition_lock.lock().await;
        if self.tenant_worker_active(tenant) {
            return Err(Self::worker_busy(tenant));
        }
        self.recover_tenant_locked(state, tenant, incarnation, resume)
            .await
    }

    pub(crate) fn worker_busy(tenant: &str) -> CogniGraphError {
        CogniGraphError::DocumentConflict(format!(
            "tenant `{tenant}` cannot be recovered while its worker is active"
        ))
    }

    /// The caller holds the transition lock and checked for active work.
    async fn recover_tenant_locked(
        self: &Arc<Self>,
        state: &AppState,
        tenant: &str,
        incarnation: &str,
        resume: bool,
    ) -> Result<usize, CogniGraphError> {
        self.forget_bodies(tenant);
        let mut recovered = 0;
        let mut ready = Vec::new();
        let mut active = HashSet::new();
        // Headers only: a terminal job needs nothing here, so its frozen
        // body is never loaded. Reconciliation, which runs first, has
        // validated the stored records.
        for header in self.list_headers(tenant).await? {
            if header.tenant != tenant
                || header.tenant_incarnation != incarnation
                || header.status.terminal()
            {
                continue;
            }
            let Some(mut job) = self.get_raw(tenant, &header.id).await? else {
                continue;
            };
            self.validate_recoverable_job(
                tenant,
                incarnation,
                &job,
                super::evaluation_source::JobOrigin::Stored,
            )?;
            match job.status {
                JobStatus::Running => {
                    let from = job.status;
                    job.status = JobStatus::Queued;
                    job.progress.phase = "queued".into();
                    job.recoveries = job.recoveries.saturating_add(1);
                    job.updated_at_ms = now_millis();
                    job.push_event(
                        "recovered",
                        JobActor::worker(),
                        Some(from),
                        Some(JobStatus::Queued),
                        Some("process restarted before a terminal checkpoint".into()),
                    );
                    self.save_raw(tenant, &job).await?;
                    self.forget_stranded(tenant, &job.id);
                    self.metrics.recovered.fetch_add(1, Ordering::Relaxed);
                    active.insert((tenant.to_string(), incarnation.to_string(), job.id.clone()));
                    ready.push((job.created_at_ms, job.id.clone()));
                    recovered += 1;
                }
                JobStatus::CancelRequested => {
                    let from = job.status;
                    job.status = JobStatus::Canceled;
                    job.progress.phase = "canceled".into();
                    job.finished_at_ms = Some(now_millis());
                    job.updated_at_ms = now_millis();
                    job.push_event(
                        "recovered_cancellation",
                        JobActor::worker(),
                        Some(from),
                        Some(JobStatus::Canceled),
                        Some("cancellation was pending when the process stopped".into()),
                    );
                    self.save_raw(tenant, &job).await?;
                    self.forget_stranded(tenant, &job.id);
                    self.release_active(tenant, incarnation, &job.id);
                    self.metrics.canceled.fetch_add(1, Ordering::Relaxed);
                }
                JobStatus::Queued => {
                    self.forget_stranded(tenant, &job.id);
                    active.insert((tenant.to_string(), incarnation.to_string(), job.id.clone()));
                    ready.push((job.created_at_ms, job.id.clone()));
                    recovered += 1;
                }
                JobStatus::Succeeded | JobStatus::Failed | JobStatus::Canceled => {}
            }
        }
        {
            let active_jobs = &mut self.active_jobs.lock().recover().slots;
            active_jobs.retain(|(active_tenant, active_incarnation, _)| {
                active_tenant != tenant || active_incarnation != incarnation
            });
            active_jobs.extend(active);
        }
        if resume {
            self.paused_tenants.lock().recover().remove(tenant);
            self.import_fences.lock().recover().remove(tenant);
        }
        // Recovered: a fence set by an earlier failed recovery is lifted
        // before the ready jobs are queued.
        self.lift_recovery_fence(tenant);
        ready.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
        for (_, id) in ready {
            self.enqueue(state, tenant.to_string(), id);
        }
        // With no worker held, a successful rebuild also resolves
        // remembered jobs that have since become terminal or disappeared.
        self.stranded
            .lock()
            .recover()
            .retain(|(owner, _), _| owner != tenant);
        self.data_errors.lock().recover().remove(tenant);
        Ok(recovered)
    }
}
