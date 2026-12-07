//! Acceptance clock: the time the server stamps on the governed records it
//! accepts. It never moves backwards within a process and never falls
//! behind the stored history the process has read, so a wall-clock step
//! back (an NTP step, a restored virtual machine) cannot stamp a record
//! before the authority it depends on.

use std::sync::atomic::{AtomicU64, Ordering};

use super::now_millis;

#[derive(Default)]
pub(crate) struct AcceptanceClock {
    floor: AtomicU64,
    /// A wall clock set by a test; zero reads the system clock.
    #[cfg(test)]
    wall: AtomicU64,
}

impl AcceptanceClock {
    /// The later of the wall clock and every acceptance time this process
    /// has issued or read from storage.
    pub(crate) fn now(&self) -> u64 {
        let wall = self.wall();
        self.floor.fetch_max(wall, Ordering::SeqCst).max(wall)
    }

    /// Hold acceptance time at or after `accepted_at_ms`, a server
    /// acceptance time read from stored history.
    pub(crate) fn observe(&self, accepted_at_ms: u64) {
        self.floor.fetch_max(accepted_at_ms, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn set_wall(&self, wall_ms: u64) {
        self.wall.store(wall_ms, Ordering::SeqCst);
    }

    /// Forget what this process has seen, as a restart does.
    #[cfg(test)]
    pub(crate) fn forget_floor(&self) {
        self.floor.store(0, Ordering::SeqCst);
    }

    fn wall(&self) -> u64 {
        #[cfg(test)]
        {
            let wall = self.wall.load(Ordering::SeqCst);
            if wall != 0 {
                return wall;
            }
        }
        now_millis()
    }
}

/// Refuse an admission whose acceptance time `at_ms` precedes `stored_at_ms`,
/// when `what` was accepted: history would later reject the record.
pub(crate) fn require_clock_at_least(
    what: &str,
    stored_at_ms: u64,
    at_ms: u64,
) -> Result<(), cognigraph_core::CogniGraphError> {
    if at_ms < stored_at_ms {
        return Err(cognigraph_core::CogniGraphError::DocumentConflict(format!(
            "server clock ({at_ms} ms) is behind the {what} accepted at {stored_at_ms} ms; \
             admission waits until the clock passes it"
        )));
    }
    Ok(())
}
