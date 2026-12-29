use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cognigraph_query::{Cancellation, ExecutionBudget};
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::ScriptStop;

/// Instructions one script may run when nothing else is set: one second of a
/// tight loop, and up to eight of a script that builds tables or text. Sorting
/// 100,000 rows by a field takes a hundredth of it.
pub const DEFAULT_INSTRUCTION_LIMIT: u64 = 1_000_000_000;

const INSTRUCTIONS: u8 = 1;
const TIME: u8 = 2;
const DEPTH: u8 = 3;

/// Shared execution limits and cancellation for one Lua engine. Cancellation
/// is permanent; instruction/time allowances restart on each `execute` call.
#[derive(Clone)]
pub struct LuaExecutionControl(Arc<State>);

struct State {
    budget: ExecutionBudget,
    /// The time in `budget`, or what it was shortened to; `u64::MAX` when
    /// there is no limit.
    time_budget_ms: AtomicU64,
    /// `u64::MAX`, which the count cannot reach, when there is no limit.
    limit: AtomicU64,
    count: AtomicU64,
    stopped: AtomicU8,
    /// The line of the script that was running when it was stopped; 0 for none.
    stopped_at: AtomicU32,
    attempted_write: AtomicBool,
    /// Whether a script is running, on the stack of its own.
    on_script_stack: AtomicBool,
    /// Whether the script is waiting for the store.
    in_store: AtomicBool,
    /// Whether there may be a reason to stop that nobody has looked for yet.
    look_now: AtomicBool,
    deadline: Mutex<Option<Instant>>,
    /// The one place that says whether the script has been cancelled, for the
    /// script and for a CGQL query of it that is computing.
    cancellation: Cancellation,
    /// Wakes a call that waits for the store, to look there. It holds nothing
    /// itself: a second flag could be seen before or after the first.
    wake: watch::Sender<()>,
}

impl LuaExecutionControl {
    pub fn new(budget: ExecutionBudget) -> Self {
        Self(Arc::new(State {
            budget,
            time_budget_ms: AtomicU64::new(budget.time_budget_ms.unwrap_or(u64::MAX)),
            limit: AtomicU64::new(DEFAULT_INSTRUCTION_LIMIT),
            count: AtomicU64::new(0),
            stopped: AtomicU8::new(0),
            stopped_at: AtomicU32::new(0),
            attempted_write: AtomicBool::new(false),
            on_script_stack: AtomicBool::new(false),
            in_store: AtomicBool::new(false),
            look_now: AtomicBool::new(false),
            deadline: Mutex::new(None),
            cancellation: Cancellation::new(),
            wake: watch::channel(()).0,
        }))
    }

    /// How long a script that starts after this may take, for a caller that
    /// knows it only then.
    pub fn set_time_budget(&self, milliseconds: Option<u64>) {
        let milliseconds = milliseconds.unwrap_or(u64::MAX);
        self.0.time_budget_ms.store(milliseconds, Ordering::Relaxed);
    }

    fn time_budget_ms(&self) -> Option<u64> {
        let milliseconds = self.0.time_budget_ms.load(Ordering::Relaxed);
        (milliseconds != u64::MAX).then_some(milliseconds)
    }

    /// Signal a dropped/timed-out request to its worker and pending callbacks.
    pub fn cancel(&self) {
        self.0.cancellation.cancel();
        self.0.wake.send_replace(());
        crate::watch::cancelled(self);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.0.cancellation.is_cancelled()
    }

    /// Whether both are the control of one engine.
    pub(crate) fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Have the next call that leads back into the script look for a reason
    /// to stop.
    pub(crate) fn look_now(&self) {
        self.0.look_now.store(true, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn is_to_look_now(&self) -> bool {
        self.0.look_now.load(Ordering::Relaxed)
    }

    pub(crate) fn is_in_store(&self) -> bool {
        self.0.in_store.load(Ordering::Relaxed)
    }

    /// Raised by [`Self::cancel`]; a running `graph.query()` reads it at its
    /// deadline checks.
    pub(crate) fn query_cancellation(&self) -> &Cancellation {
        &self.0.cancellation
    }

    /// Whether a script of this engine has tried to write, also when the write
    /// or the script failed. It is never taken back.
    pub fn attempted_write(&self) -> bool {
        self.0.attempted_write.load(Ordering::Relaxed)
    }

    /// Raised by whatever is about to write.
    pub(crate) fn write_attempt(&self) -> &AtomicBool {
        &self.0.attempted_write
    }

    pub(crate) fn start(&self) -> Result<(), ScriptStop> {
        self.0.count.store(0, Ordering::Relaxed);
        self.0.stopped.store(0, Ordering::Relaxed);
        self.0.stopped_at.store(0, Ordering::Relaxed);
        self.0.look_now.store(false, Ordering::Relaxed);
        // A budget that reaches past the end of the clock never runs out.
        *self.0.deadline.lock().expect("Lua deadline lock") = self
            .time_budget_ms()
            .and_then(|ms| Instant::now().checked_add(Duration::from_millis(ms)));
        self.check()
    }

    /// Note why the script is stopped, and where it was. The first place
    /// counts: a stop inside a coroutine is raised again in what resumed it.
    pub(crate) fn note_stop(&self, stop: ScriptStop, line: Option<u32>) {
        match stop {
            ScriptStop::InstructionLimit => self.stop(INSTRUCTIONS),
            ScriptStop::TimeBudget => self.stop(TIME),
            ScriptStop::CallDepth => self.stop(DEPTH),
            // It is remembered by itself.
            ScriptStop::Cancelled => {}
            // The script goes on after a refused allocation.
            ScriptStop::MemoryLimit => {}
        }
        self.0
            .stopped_at
            .compare_exchange(0, line.unwrap_or(0), Ordering::Relaxed, Ordering::Relaxed)
            .ok();
    }

    pub(crate) fn stopped_at(&self) -> Option<u32> {
        match self.0.stopped_at.load(Ordering::Relaxed) {
            0 => None,
            line => Some(line),
        }
    }

    /// The limits the script and each of its queries run under.
    pub(crate) fn budget(&self) -> ExecutionBudget {
        ExecutionBudget {
            time_budget_ms: self.time_budget_ms(),
            ..self.0.budget
        }
    }

    /// Run `script` on a stack of its own, which [`Self::check`] measures.
    pub(crate) fn on_script_stack<T>(&self, script: impl FnOnce() -> T) -> T {
        crate::stack::run(|| {
            let _flag = Flag::raise(&self.0.on_script_stack);
            script()
        })
    }

    pub(crate) fn is_out_of_stack(&self) -> bool {
        self.0.on_script_stack.load(Ordering::Relaxed) && crate::stack::is_used_up()
    }

    /// The first reason to stop stays the reason.
    fn stop(&self, reason: u8) {
        self.0
            .stopped
            .compare_exchange(0, reason, Ordering::Relaxed, Ordering::Relaxed)
            .ok();
    }

    /// The ceiling on the script's Lua memory: the CGQL memory budget, or
    /// none when the budget sets none.
    pub(crate) fn memory_limit(&self) -> Option<u64> {
        self.0.budget.max_memory_bytes
    }

    /// The script's row budget, the one each CGQL query it runs receives.
    pub(crate) fn row_budget(&self) -> Option<u64> {
        self.0.budget.max_source_rows
    }

    pub(crate) fn set_instruction_limit(&self, limit: Option<u64>) {
        self.0
            .limit
            .store(limit.unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        *self.0.deadline.lock().expect("Lua deadline lock")
    }

    pub(crate) fn check(&self) -> Result<(), ScriptStop> {
        if self.is_cancelled() {
            return Err(ScriptStop::Cancelled);
        }
        if self.deadline().is_some_and(|d| Instant::now() >= d) {
            self.stop(TIME);
        }
        if self.is_out_of_stack() {
            self.stop(DEPTH);
        }
        match self.0.stopped.load(Ordering::Relaxed) {
            INSTRUCTIONS => Err(ScriptStop::InstructionLimit),
            TIME => Err(ScriptStop::TimeBudget),
            DEPTH => Err(ScriptStop::CallDepth),
            _ => Ok(()),
        }
    }

    /// Whether one of the reasons to stop has been met. Unlike
    /// [`Self::check`] it looks for no new one, so it costs next to nothing.
    pub(crate) fn is_stopped(&self) -> bool {
        self.0.stopped.load(Ordering::Relaxed) != 0 || self.is_cancelled()
    }

    /// The script has run that many instructions more.
    pub(crate) fn tick(&self, instructions: u64) -> Result<(), ScriptStop> {
        let count = self.0.count.fetch_add(instructions, Ordering::Relaxed) + instructions;
        if count >= self.0.limit.load(Ordering::Relaxed) {
            self.stop(INSTRUCTIONS);
        }
        self.check()
    }

    /// Rows are per CGQL query; elapsed time is shared by the whole script.
    pub(crate) fn query_budget(&self) -> Result<ExecutionBudget, ScriptStop> {
        self.check()?;
        Ok(ExecutionBudget {
            max_source_rows: self.0.budget.max_source_rows,
            time_budget_ms: self.deadline().map(|d| {
                d.saturating_duration_since(Instant::now())
                    .as_millis()
                    .min(u64::MAX as u128) as u64
            }),
            ..self.0.budget
        })
    }

    /// Enforce the same deadline/cancellation around every graph callback.
    /// Synchronous backend work is cooperative: it must yield or return before
    /// a timer can stop its future; no later Lua callback is admitted. A CGQL
    /// query reads the deadline and the cancellation itself.
    pub(crate) fn block_on<F: Future>(
        &self,
        handle: &Handle,
        future: F,
    ) -> Result<F::Output, ScriptStop> {
        let output = self.wait(handle, future)?;
        self.check()?;
        Ok(output)
    }

    /// What `future` answers unless the script has to stop before that.
    fn wait<F: Future>(&self, handle: &Handle, future: F) -> Result<F::Output, ScriptStop> {
        self.check()?;
        let _flag = Flag::raise(&self.0.in_store);
        let mut cancelled = self.0.wake.subscribe();
        let deadline = self.deadline();
        handle.block_on(async {
            let timeout = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d.into()).await,
                    None => std::future::pending().await,
                }
            };
            // Subscribe before checking, so a cancellation cannot be missed.
            self.check()?;
            tokio::select! {
                biased;
                _ = cancelled.changed() => Err(ScriptStop::Cancelled),
                _ = timeout => {
                    self.stop(TIME);
                    Err(ScriptStop::TimeBudget)
                }
                result = future => Ok(result),
            }
        })
    }

    /// [`Self::block_on`] for a call that writes. What has been written is
    /// answered, however late: only the next call finds the time used up.
    pub(crate) fn block_on_write<F: Future>(
        &self,
        handle: &Handle,
        write: F,
    ) -> Result<F::Output, ScriptStop> {
        self.0.attempted_write.store(true, Ordering::Relaxed);
        self.wait(handle, write)
    }

    /// The script has come to its end. One that may have written something is
    /// not late any more: its caller has to learn what it did.
    pub(crate) fn finish(&self) -> Result<(), ScriptStop> {
        if self.attempted_write() {
            *self.0.deadline.lock().expect("Lua deadline lock") = None;
        }
        self.check()
    }
}

/// A flag that is raised until this is dropped.
struct Flag<'a>(&'a AtomicBool);

impl<'a> Flag<'a> {
    fn raise(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::Relaxed);
        Self(flag)
    }
}

impl Drop for Flag<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl Default for LuaExecutionControl {
    fn default() -> Self {
        Self::new(ExecutionBudget::default())
    }
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;
