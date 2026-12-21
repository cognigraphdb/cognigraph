//! Stranded jobs: a durable record that says `Running` or `CancelRequested`
//! while no worker holds it, or `Queued` while nothing has scheduled it.
//!
//! The dispatcher ends a worker's error or panic with a failure transition.
//! When that write fails the record keeps saying `Running`, nothing is
//! scheduled, and the active slot stays held. The write is retried a few
//! times; if the store keeps refusing, the failure is logged and remembered
//! here so an Admin can finish it (`POST /api/admin/jobs/recover`) without a
//! restart. A restart still requeues such records as before.
//!
//! A step that was refused before it claimed its job did nothing. Its job is
//! not stranded: the dispatcher keeps it and tries again after a delay.

use super::*;

/// Delays before each attempt at a worker failure transition.
const FAILURE_WRITE_DELAYS_MS: [u64; 3] = [0, 50, 250];

#[derive(Debug, Clone, Serialize)]
pub struct StrandedJob {
    pub id: String,
    pub from: JobStatus,
    pub to: JobStatus,
    /// Why the job stays as it is: its stored work cannot be scheduled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StrandedRecovery {
    pub dry_run: bool,
    pub jobs: Vec<StrandedJob>,
}

impl JobManager {
    /// Record a worker failure, retrying the write, and say what follows. If
    /// it still cannot be written, a step that had not claimed its job is
    /// `Refused` and repeated later. Any other failure is logged and
    /// remembered for operator recovery; the slot stays held because the
    /// record still claims the job is active.
    pub(super) async fn record_failure(
        &self,
        tenant: &str,
        id: &str,
        message: String,
    ) -> DispatchOutcome {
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
                    return DispatchOutcome::Complete;
                }
                Err(error) => last_error = Some(error),
            }
        }
        let error = last_error.expect("at least one attempt");
        // Repeating the step does not help a record that does not parse.
        let unreadable = matches!(
            error,
            CogniGraphError::UnreadableRecord(_) | CogniGraphError::SerializationError(_)
        );
        if !unreadable && !self.scheduler.lock().recover().begun {
            tracing::error!(
                tenant,
                job_id = id,
                %error,
                failure = %message,
                "the store refused a durable job before its step began, and the record of that failure; the job stays scheduled and is tried again after a delay"
            );
            return DispatchOutcome::Refused;
        }
        let status = match self.get_raw(tenant, id).await {
            Ok(Some(job)) => format!("{:?}", job.status),
            _ => "unknown".into(),
        };
        tracing::error!(
            tenant,
            job_id = id,
            status,
            %error,
            failure = %message,
            "durable job failure could not be recorded; the job keeps its stored status and its slot until POST /api/admin/jobs/recover or a restart"
        );
        self.remember_stranded(tenant, id, Some(message));
        DispatchOutcome::Complete
    }

    /// Remember a job whose record could not leave an active state. `None`
    /// means it should be requeued; `Some` carries the failure to record.
    pub(super) fn remember_stranded(&self, tenant: &str, id: &str, failure: Option<String>) {
        self.stranded.lock().recover().insert(
            (tenant.to_string(), id.to_string()),
            StrandedJobState {
                failure,
                panicked: false,
            },
        );
    }

    /// The dispatcher's own work on a job panicked. The panic is contained, so
    /// the other jobs go on; this one is counted as stranded, and health names
    /// it until the tenant's jobs are recovered.
    pub(super) fn strand_after_panic(
        &self,
        tenant: &str,
        id: &str,
        panic: &str,
        failure: Option<String>,
    ) {
        tracing::error!(
            tenant,
            job_id = id,
            panic,
            "the dispatcher panicked over a durable job; the job keeps its stored status until POST /api/admin/jobs/recover or a restart"
        );
        self.stranded.lock().recover().insert(
            (tenant.to_string(), id.to_string()),
            StrandedJobState {
                failure,
                panicked: true,
            },
        );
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
    /// requeued, as a restart would. A `Queued` record nothing has scheduled
    /// is scheduled as it is, unless the tenant is paused: its activation
    /// does that. Scheduled work is never touched. A job whose stored work
    /// cannot be scheduled is reported as refused and left as it is; a dry
    /// run reads the same bodies to say so. An unreadable body still ends
    /// the call with its error, in a dry run too.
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
            .map(|((_, id), state)| (id.clone(), state.failure.clone()))
            .collect();
        let paused = self.tenant_paused(tenant) || self.shutting_down.load(Ordering::Acquire);
        let mut waiting = HashSet::new();
        let mut jobs = Vec::new();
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
                (JobStatus::Queued, _) if paused => {
                    waiting.insert(header.id.clone());
                    continue;
                }
                (JobStatus::Queued, _) => JobStatus::Queued,
                _ => continue,
            };
            // A requeue schedules the stored work, so that is checked before
            // the job is reported: a preview and its apply say the same, and
            // a job refused by that check does not keep the jobs after it
            // from recovery. A body that cannot be read still ends the call.
            let job = if dry_run && to != JobStatus::Queued {
                None
            } else {
                self.get_raw(tenant, &header.id).await?
            };
            let refused = match &job {
                Some(job) if to == JobStatus::Queued => self.validate_stored_work(job).err(),
                _ => None,
            };
            jobs.push(StrandedJob {
                id: header.id.clone(),
                from: header.status,
                to: if refused.is_some() { header.status } else { to },
                refused: refused.map(|error| error.to_string()),
            });
            if dry_run || jobs.last().is_some_and(|job| job.refused.is_some()) {
                continue;
            }
            let Some(mut job) = job else {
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
                    if from != JobStatus::Queued {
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
                                "no worker held the running job; requeued by operator recovery"
                                    .into(),
                            ),
                        );
                        self.save_raw(tenant, &job).await?;
                        self.metrics.recovered.fetch_add(1, Ordering::Relaxed);
                    }
                    self.active_jobs.lock().recover().slots.insert((
                        tenant.to_string(),
                        incarnation.to_string(),
                        job.id.clone(),
                    ));
                    // A later record may fail: schedule this one before the
                    // next fallible step.
                    self.enqueue(state, tenant.to_string(), job.id.clone());
                }
            }
            self.forget_stranded(tenant, &job.id);
        }
        if !dry_run {
            // A remembered job that is no longer active (or no longer exists)
            // needs nothing more.
            let reported: HashSet<&str> = jobs.iter().map(|job| job.id.as_str()).collect();
            for id in remembered.keys() {
                if !reported.contains(id.as_str()) && !held.contains(id) && !waiting.contains(id) {
                    self.forget_stranded(tenant, id);
                }
            }
        }
        Ok(StrandedRecovery { dry_run, jobs })
    }
}
