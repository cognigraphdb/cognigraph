//! CPU stages of verified consumption.
//!
//! Parsing, canonicalising and hashing artifacts of tens of megabytes are
//! synchronous. They run here, one stage at a time, so a caller can observe
//! a cancellation or a deadline between stages.

use super::*;

/// Run one CPU stage of verified consumption on the blocking pool. The
/// stage owns its inputs; retained artifact bytes are shared, not copied.
pub(crate) async fn cpu_stage<T: Send + 'static>(
    stage: &'static str,
    work: impl FnOnce() -> Result<T, CogniGraphError> + Send + 'static,
) -> Result<T, CogniGraphError> {
    #[cfg(test)]
    let probe = probe::for_stage(stage);
    let (result, _passes) = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        if let Some(probe) = &probe {
            probe.enter();
        }
        #[cfg(test)]
        crate::alloc_probe::mark(format!("until {stage}"));
        let before = probe::passes();
        let result = work();
        #[cfg(test)]
        crate::alloc_probe::mark(stage);
        (result, probe::passes() - before)
    })
    .await
    .map_err(|error| {
        CogniGraphError::BackendError(format!(
            "verified consumption stage `{stage}` did not finish: {error}"
        ))
    })?;
    #[cfg(test)]
    probe::credit(_passes);
    result
}

/// Canonical passes are counted per thread in tests only.
#[cfg(not(test))]
mod probe {
    pub(super) fn passes() -> u64 {
        0
    }
}

/// Test probes: delay a named stage and record when it started.
#[cfg(test)]
pub(crate) mod probe {
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    pub(crate) struct StageProbe {
        stage: &'static str,
        delay: Duration,
        started_at: Mutex<Option<Instant>>,
    }

    impl StageProbe {
        pub(crate) fn enter(&self) {
            *self.started_at.lock().unwrap() = Some(Instant::now());
            std::thread::sleep(self.delay);
        }

        pub(crate) fn started_at(&self) -> Option<Instant> {
            *self.started_at.lock().unwrap()
        }

        /// Wait, without blocking the runtime, until the stage has started.
        /// Panics after a minute: a job that fails before the stage never
        /// starts it.
        pub(crate) async fn wait_started(&self) -> Instant {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                if let Some(started) = self.started_at() {
                    return started;
                }
                assert!(
                    Instant::now() < deadline,
                    "stage `{}` did not start within a minute",
                    self.stage
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }

    thread_local! {
        static PROBE: RefCell<Option<Arc<StageProbe>>> = const { RefCell::new(None) };
    }

    /// Delay `stage` by `delay` for consumption driven from this thread.
    pub(crate) fn install(stage: &'static str, delay: Duration) -> Arc<StageProbe> {
        let probe = Arc::new(StageProbe {
            stage,
            delay,
            started_at: Mutex::new(None),
        });
        PROBE.with(|slot| *slot.borrow_mut() = Some(probe.clone()));
        probe
    }

    pub(crate) fn clear() {
        PROBE.with(|slot| *slot.borrow_mut() = None);
    }

    /// Canonical passes made on this thread, in both canonical forms.
    pub(super) fn passes() -> u64 {
        crate::promotions::CANONICAL_PASSES.with(std::cell::Cell::get)
            + cognigraph_governance::pass_counters::canonical_passes()
    }

    /// Credit a stage's passes to the thread that awaited it.
    pub(super) fn credit(passes: u64) {
        cognigraph_governance::pass_counters::add(passes);
    }

    pub(super) fn for_stage(stage: &'static str) -> Option<Arc<StageProbe>> {
        PROBE.with(|slot| {
            slot.borrow()
                .as_ref()
                .filter(|probe| probe.stage == stage)
                .cloned()
        })
    }
}
