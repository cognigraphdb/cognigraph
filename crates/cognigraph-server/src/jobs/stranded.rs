//! Stranded jobs: a durable record that says `Running` or `CancelRequested`
//! while no worker holds it.
//!
//! The dispatcher ends a worker's error or panic with a failure transition.
//! When that write fails the record keeps saying `Running`, nothing is
//! scheduled, and the active slot stays held. The write is retried a few
//! times; if the store keeps refusing, the failure is logged and remembered
//! here so an Admin can finish it (`POST /api/admin/jobs/recover`) without a
//! restart. A restart still requeues such records as before.

use super::*;

/// Delays before each attempt at a worker failure transition.
const FAILURE_WRITE_DELAYS_MS: [u64; 3] = [0, 50, 250];

#[derive(Debug, Clone, Serialize)]
pub struct StrandedJob {
    pub id: String,
    pub from: JobStatus,
    pub to: JobStatus,
}

#[derive(Debug, Clone, Serialize)]
pub struct StrandedRecovery {
    pub dry_run: bool,
    pub jobs: Vec<StrandedJob>,
}

impl JobManager {
    /// Record a worker failure, retrying the write. A failure that still
    /// cannot be written is logged and remembered for operator recovery; the
    /// slot stays held because the record still claims the job is active.
    pub(super) async fn record_failure(&self, tenant: &str, id: &str, message: String) {
        let mut last_error = None;
        for delay in FAILURE_WRITE_DELAYS_MS {
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            #[cfg(test)]
            self.failure_write_attempts.fetch_add(1, Ordering::AcqRel);
            match self.fail_job(tenant, id, message.clone()).await {
                Ok(()) => {
                    self.forget_stranded(tenant, id);
                    return;
                }
                Err(error) => last_error = Some(error),
            }
        }
        let error = last_error.expect("at least one attempt");
        tracing::error!(
            tenant,
            job_id = id,
            %error,
            failure = %message,
            "durable job failure could not be recorded; the job stays Running with its slot held until POST /api/admin/jobs/recover or a restart"
        );
        self.remember_stranded(tenant, id, Some(message));
    }

    /// Remember a job whose record could not leave an active state. `None`
    /// means it should be requeued; `Some` carries the failure to record.
    pub(super) fn remember_stranded(&self, tenant: &str, id: &str, failure: Option<String>) {
        self.stranded
            .lock()
            .recover()
            .insert((tenant.to_string(), id.to_string()), failure);
    }

    pub(super) fn forget_stranded(&self, tenant: &str, id: &str) {
        self.stranded
            .lock()
            .recover()
            .remove(&(tenant.to_string(), id.to_string()));
    }

    /// Jobs of `tenant` this process could not move out of an active state.
    pub(super) fn stranded_count(&self, tenant: &str) -> usize {
        self.stranded
            .lock()
            .recover()
            .keys()
            .filter(|(stranded_tenant, _)| stranded_tenant == tenant)
            .count()
    }

    /// Finish every job of this tenant incarnation whose record is `Running`
    /// or `CancelRequested` while no worker holds or has scheduled it: a
    /// remembered failure is written as `Failed`, a pending cancellation as
    /// `Canceled` (both release the slot), and any other `Running` record is
    /// requeued, as a restart would. Scheduled work is never touched.
    pub async fn recover_stranded(
        self: &Arc<Self>,
        state: &AppState,
        tenant: &str,
        incarnation: &str,
        dry_run: bool,
    ) -> Result<StrandedRecovery, CogniGraphError> {
        self.ensure_repository(tenant).await?;
        let _guard = self.transition_lock.lock().await;
        let held: HashSet<String> = self
            .scheduled
            .lock()
            .recover()
            .iter()
            .filter(|(scheduled_tenant, _)| scheduled_tenant == tenant)
            .map(|(_, id)| id.clone())
            .collect();
        let remembered: HashMap<String, Option<String>> = self
            .stranded
            .lock()
            .recover()
            .iter()
            .filter(|((stranded_tenant, _), _)| stranded_tenant == tenant)
            .map(|((_, id), failure)| (id.clone(), failure.clone()))
            .collect();
        let mut jobs = Vec::new();
        let mut requeued = Vec::new();
        for header in self.list_headers(tenant).await? {
            if header.tenant != tenant
                || header.tenant_incarnation != incarnation
                || header.archived_at_ms.is_some()
                || held.contains(&header.id)
            {
                continue;
            }
            let failure = remembered.get(&header.id).cloned().flatten();
            let to = match (header.status, &failure) {
                (JobStatus::Running, Some(_)) => JobStatus::Failed,
                (JobStatus::Running, None) => JobStatus::Queued,
                (JobStatus::CancelRequested, _) => JobStatus::Canceled,
                _ => continue,
            };
            jobs.push(StrandedJob {
                id: header.id.clone(),
                from: header.status,
                to,
            });
            if dry_run {
                continue;
            }
            let Some(mut job) = self.get_raw(tenant, &header.id).await? else {
                continue;
            };
            match to {
                JobStatus::Failed => {
                    self.fail_job_locked(tenant, &job.id, failure.unwrap_or_default())
                        .await?
                }
                JobStatus::Canceled => {
                    self.finish_canceled(
                        tenant,
                        &mut job,
                        "no worker held the job; cancellation finished by operator recovery",
                    )
                    .await?
                }
                _ => {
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
                        Some(
                            "no worker held the running job; requeued by operator recovery".into(),
                        ),
                    );
                    self.save_raw(tenant, &job).await?;
                    self.metrics.recovered.fetch_add(1, Ordering::Relaxed);
                    self.active_jobs.lock().recover().insert((
                        tenant.to_string(),
                        incarnation.to_string(),
                        job.id.clone(),
                    ));
                    requeued.push(job.id.clone());
                }
            }
            self.forget_stranded(tenant, &job.id);
        }
        if !dry_run {
            // A remembered job that is no longer active (or no longer exists)
            // needs nothing more.
            let reported: HashSet<&str> = jobs.iter().map(|job| job.id.as_str()).collect();
            for id in remembered.keys() {
                if !reported.contains(id.as_str()) && !held.contains(id) {
                    self.forget_stranded(tenant, id);
                }
            }
        }
        drop(_guard);
        for id in requeued {
            self.enqueue(state, tenant.to_string(), id);
        }
        Ok(StrandedRecovery { dry_run, jobs })
    }
}
