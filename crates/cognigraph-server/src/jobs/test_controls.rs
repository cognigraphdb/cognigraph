//! Test controls.

use super::*;

impl JobManager {
    /// `recover_tenant_and_marker` as one result, for tests of the jobs alone.
    #[cfg(test)]
    pub(crate) async fn recover_tenant(
        self: &Arc<Self>,
        state: AppState,
        tenant: String,
        incarnation: String,
    ) -> Result<usize, CogniGraphError> {
        match self
            .recover_tenant_and_marker(state, tenant.clone(), incarnation)
            .await?
        {
            JobRecovery::Complete { count, marker } => marker.map(|()| count),
            JobRecovery::Busy => Err(Self::worker_busy(&tenant)),
        }
    }

    /// Fail the next `count` job-record writes whose new status is one of
    /// `statuses` (`usize::MAX`: until stopped).
    #[cfg(test)]
    pub(super) fn fail_job_record_writes(&self, statuses: &[JobStatus], count: usize) {
        *self.injected_write_faults.lock().recover() = Some((statuses.to_vec(), count));
    }

    #[cfg(test)]
    pub(super) fn stop_failing_job_record_writes(&self) {
        *self.injected_write_faults.lock().recover() = None;
    }

    #[cfg(test)]
    pub(super) fn take_injected_write_fault(&self, status: JobStatus) -> bool {
        let mut faults = self.injected_write_faults.lock().recover();
        match faults.as_mut() {
            Some((statuses, remaining)) if *remaining > 0 && statuses.contains(&status) => {
                if *remaining != usize::MAX {
                    *remaining -= 1;
                }
                true
            }
            _ => false,
        }
    }

    #[cfg(test)]
    pub(super) fn failure_write_attempts(&self) -> usize {
        self.failure_write_attempts.load(Ordering::Acquire)
    }

    /// Stand in for the worker running a step of `tenant` (with worker
    /// claims paused, nothing else sets it).
    #[cfg(test)]
    pub(crate) fn pretend_running(&self, tenant: Option<&str>) {
        self.active_jobs.lock().recover().executing =
            tenant.map(|name| (name.into(), String::new()));
    }

    #[cfg(test)]
    pub(crate) fn pause_worker_claims(&self) {
        self.worker_claims_paused.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn resume_worker_claims(&self) {
        self.worker_claims_paused.store(false, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn panic_worker_once(&self) {
        self.panic_next_worker.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn pause_admission_reservations(&self) {
        self.admission_reservations_paused
            .store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn resume_admission_reservations(&self) {
        self.admission_reservations_paused
            .store(false, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) async fn wait_for_admission_candidate(&self) {
        for _ in 0..1_000 {
            if self.admission_waiting.load(Ordering::Acquire) {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("job submission never reached the final admission boundary");
    }

    /// Make the next batch stop before its checkpoint, after its work has
    /// committed, until `release_held_checkpoint`.
    #[cfg(test)]
    pub(super) fn hold_next_checkpoint(&self) {
        self.checkpoint_hold.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) async fn wait_for_held_checkpoint(&self) {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            self.checkpoint_reached.notified(),
        )
        .await
        .expect("no batch reached its checkpoint");
    }

    #[cfg(test)]
    pub(super) fn release_held_checkpoint(&self) {
        self.checkpoint_release.notify_one();
    }

    /// Called by the worker before each batch checkpoint.
    #[cfg(test)]
    pub(super) async fn hold_at_checkpoint(&self) {
        if self.checkpoint_hold.swap(false, Ordering::AcqRel) {
            self.checkpoint_reached.notify_one();
            self.checkpoint_release.notified().await;
        }
    }

    #[cfg(test)]
    pub(super) fn set_cleanup_delay_ms(&self, delay: u64) {
        self.cleanup_delay_ms.store(delay, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn set_artifact_consumption_delay_ms(&self, delay: u64) {
        self.artifact_consumption_delay_ms
            .store(delay, Ordering::Release);
        self.artifact_consumption_started
            .store(false, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) async fn wait_for_artifact_consumption_started(&self) {
        for _ in 0..1_000 {
            if self
                .artifact_consumption_started
                .swap(false, Ordering::AcqRel)
            {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("M21 worker never entered artifact consumption");
    }
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct Gate {
    armed: AtomicBool,
    arrived: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[cfg(test)]
impl Gate {
    pub(crate) fn arm(&self) {
        self.armed.store(true, Ordering::Release);
    }

    pub(crate) async fn wait(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(10), self.arrived.notified())
            .await
            .expect("worker did not reach test gate");
    }

    pub(super) async fn stop_if_armed(&self) {
        if self.armed.swap(false, Ordering::AcqRel) {
            self.arrived.notify_one();
            self.release.notified().await;
        }
    }

    pub(crate) fn release(&self) {
        self.release.notify_one();
    }
}
