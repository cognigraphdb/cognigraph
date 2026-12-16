//! Dispatch.

use super::*;
use crate::panic_boundary::contained;

/// How long a tenant's queue waits after the store refused a claim: doubled
/// for each refusal of the same job in a row, up to the maximum.
const REFUSED_DELAY_MS: u64 = 500;
const REFUSED_DELAY_MAX_MS: u64 = 30_000;

fn refused_delay(refusals: u32) -> std::time::Duration {
    let doubled = REFUSED_DELAY_MS.saturating_mul(1 << refusals.saturating_sub(1).min(16));
    std::time::Duration::from_millis(doubled.min(REFUSED_DELAY_MAX_MS))
}

impl JobManager {
    pub(super) fn enqueue(self: &Arc<Self>, state: &AppState, tenant: String, id: String) {
        // Shutdown clears queued keys under this lock. Never add one after
        // the dispatcher has been drained.
        let mut scheduler = self.scheduler.lock().recover();
        if self.shutting_down.load(Ordering::Acquire) || self.tenant_paused(&tenant) {
            return;
        }
        let key = (tenant.clone(), id.clone());
        let mut scheduled = self.scheduled.lock().recover();
        if scheduled.contains(&key) {
            if scheduler.running.as_ref() == Some(&key) {
                scheduler.handoff = Some(DispatchOutcome::Continue);
            }
            return;
        }
        scheduled.insert(key);
        scheduler
            .by_tenant
            .entry(tenant.clone())
            .or_default()
            .push_back(ScheduledWork {
                retry_at: None,
                refusals: 0,
                runtime: JobRuntime::from_state(state),
                tenant: tenant.clone(),
                id,
            });
        let tenant_running = scheduler
            .running
            .as_ref()
            .is_some_and(|(running_tenant, _)| running_tenant == &tenant);
        if !tenant_running && !scheduler.rotation.iter().any(|queued| queued == &tenant) {
            scheduler.rotation.push_back(tenant);
        }
        let spawn = !scheduler.dispatcher_alive;
        if spawn {
            scheduler.dispatcher_alive = true;
        }
        drop(scheduled);
        drop(scheduler);
        if spawn {
            let manager = self.clone();
            tokio::spawn(async move { manager.dispatch_loop().await });
        }
    }

    pub(super) async fn dispatch_loop(self: Arc<Self>) {
        loop {
            let work = {
                let mut scheduler = self.scheduler.lock().recover();
                if self.shutting_down.load(Ordering::Acquire) || scheduler.rotation.is_empty() {
                    scheduler.dispatcher_alive = false;
                    return;
                };
                // Bypass a tenant waiting for a store. Other tenants can
                // still use a store they already have open.
                let now = tokio::time::Instant::now();
                let ready = scheduler.rotation.iter().position(|name| {
                    scheduler
                        .by_tenant
                        .get(name)
                        .and_then(|queue| queue.front())
                        .and_then(|work| work.retry_at)
                        .is_none_or(|at| at <= now)
                });
                ready.and_then(|index| {
                    let tenant = scheduler.rotation.remove(index)?;
                    let work = scheduler
                        .by_tenant
                        .get_mut(&tenant)
                        .and_then(VecDeque::pop_front);
                    if scheduler
                        .by_tenant
                        .get(&tenant)
                        .is_some_and(VecDeque::is_empty)
                    {
                        scheduler.by_tenant.remove(&tenant);
                    }
                    let work = work?;
                    scheduler.running = Some((work.tenant.clone(), work.id.clone()));
                    scheduler.begun = false;
                    Some(work)
                })
            };
            let Some(work) = work else {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                continue;
            };
            self.metrics.dispatches.fetch_add(1, Ordering::Relaxed);
            let manager = self.clone();
            let runtime = work.runtime.clone();
            let tenant = work.tenant.clone();
            let id = work.id.clone();
            self.active_jobs.lock().recover().executing = Some((tenant.clone(), id.clone()));
            let execution =
                tokio::spawn(async move { manager.execute_work(runtime, tenant, id).await }).await;
            self.active_jobs.lock().recover().executing = None;
            let outcome = match execution {
                Ok(outcome) => outcome,
                Err(error) => {
                    tracing::error!(
                        tenant = work.tenant,
                        job_id = work.id,
                        %error,
                        "durable job worker panicked"
                    );
                    let message = format!("worker task failed: {error}");
                    let recording = self.record_failure(&work.tenant, &work.id, message.clone());
                    match contained(recording).await {
                        Ok(outcome) => outcome,
                        Err(panic) => {
                            self.strand_after_panic(&work.tenant, &work.id, &panic, Some(message));
                            DispatchOutcome::Complete
                        }
                    }
                }
            };
            #[cfg(test)]
            {
                self.cleanup.stop_if_armed().await;
                let delay = self.cleanup_delay_ms.load(Ordering::Acquire);
                if delay > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                }
            }
            self.finish_dispatch(work, outcome).await;
        }
    }

    pub(super) async fn execute_work(
        self: Arc<Self>,
        runtime: JobRuntime,
        tenant: String,
        id: String,
    ) -> DispatchOutcome {
        #[cfg(test)]
        if self.worker_claims_paused.load(Ordering::Acquire) {
            return DispatchOutcome::Parked;
        }
        // Pin only for this step, never across queue waits or cleanup.
        // Pool pressure is a scheduling delay, not a failed attempt.
        let _store = match runtime
            .registry
            .as_ref()
            .map(|registry| registry.store(&tenant))
            .transpose()
        {
            Ok(store) => store,
            Err(CogniGraphError::CapacityExceeded(_)) => return DispatchOutcome::StoreBusy,
            Err(error) => return self.record_failure(&tenant, &id, error.to_string()).await,
        };
        let result: Result<DispatchOutcome, CogniGraphError> = CURRENT_TENANT
            .scope(tenant.clone(), self.run_job(&runtime, &tenant, &id))
            .await;
        match result {
            Ok(outcome) => outcome,
            Err(error) => {
                tracing::warn!(tenant, job_id = id, error = %error, "durable job failed");
                self.record_failure(&tenant, &id, error.to_string()).await
            }
        }
    }

    pub(super) async fn finish_dispatch(&self, mut work: ScheduledWork, outcome: DispatchOutcome) {
        // The retry write and its handoff share this lock. Do not rely on
        // another store read after the submitting request releases its pin.
        let _guard = self.transition_lock.lock().await;
        let outcome = match outcome {
            DispatchOutcome::Continue | DispatchOutcome::Refused
                if self.shutting_down.load(Ordering::Acquire)
                    || self.tenant_paused(&work.tenant) =>
            {
                let requeue = async {
                    match self.load_step(&work.tenant, &work.id).await? {
                        Some(mut job) if job.status == JobStatus::Running => {
                            self.requeue_interrupted(&work.tenant, &mut job).await
                        }
                        _ => Ok(()),
                    }
                };
                match contained(requeue).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        tracing::error!(
                            tenant = work.tenant,
                            job_id = work.id,
                            %error,
                            "durable job requeue could not be recorded; the job keeps its stored status until the tenant is activated, POST /api/admin/jobs/recover or a restart"
                        );
                        self.remember_stranded(&work.tenant, &work.id, None);
                    }
                    Err(panic) => self.strand_after_panic(&work.tenant, &work.id, &panic, None),
                }
                DispatchOutcome::Parked
            }
            outcome => outcome,
        };

        #[cfg(test)]
        self.handoff.stop_if_armed().await;
        let mut scheduler = self.scheduler.lock().recover();
        scheduler.running = None;
        let outcome = scheduler.handoff.take().unwrap_or(outcome);
        let again = matches!(
            outcome,
            DispatchOutcome::Continue | DispatchOutcome::StoreBusy | DispatchOutcome::Refused
        );
        if again && !self.shutting_down.load(Ordering::Acquire) && !self.tenant_paused(&work.tenant)
        {
            let now = tokio::time::Instant::now();
            let queue = scheduler.by_tenant.entry(work.tenant.clone()).or_default();
            if outcome == DispatchOutcome::Refused {
                // The whole queue waits, since the store refused the write
                // and not the job. The next job is tried first, so one that
                // is refused each time does not hold back the others.
                work.refusals = work.refusals.saturating_add(1);
                work.retry_at = None;
                let delay = refused_delay(work.refusals);
                queue.push_back(work.clone());
                if let Some(next) = queue.front_mut() {
                    next.retry_at = Some(now + delay);
                }
            } else {
                work.refusals = 0;
                work.retry_at = (outcome == DispatchOutcome::StoreBusy)
                    .then(|| now + std::time::Duration::from_millis(100));
                queue.push_front(work.clone());
            }
        } else {
            self.scheduled
                .lock()
                .recover()
                .remove(&(work.tenant.clone(), work.id.clone()));
        }
        if scheduler
            .by_tenant
            .get(&work.tenant)
            .is_some_and(|queue| !queue.is_empty())
            && !scheduler
                .rotation
                .iter()
                .any(|queued| queued == &work.tenant)
        {
            scheduler.rotation.push_back(work.tenant);
        }
    }
}
