use super::*;
use std::sync::atomic::AtomicBool;

struct Dropped(Arc<AtomicBool>);
impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cancellation_drops_a_pending_backend_future() {
    let control = LuaExecutionControl::default();
    control.start().unwrap();
    let worker_control = control.clone();
    let dropped = Arc::new(AtomicBool::new(false));
    let worker_dropped = dropped.clone();
    let (entered, ready) = tokio::sync::oneshot::channel();
    let handle = Handle::current();
    let worker = tokio::task::spawn_blocking(move || {
        worker_control
            .block_on(&handle, async {
                let _guard = Dropped(worker_dropped);
                entered.send(()).unwrap();
                std::future::pending::<()>().await;
            })
            .map_err(|e| e.to_string())
    });
    ready.await.unwrap();
    control.cancel();
    let err = tokio::time::timeout(Duration::from_secs(2), worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(err.contains("cancelled"));
    assert!(dropped.load(Ordering::SeqCst));
}

#[tokio::test(flavor = "multi_thread")]
async fn callbacks_share_one_absolute_deadline() {
    let handle = Handle::current();
    tokio::task::spawn_blocking(move || {
        // Ample for the first callback, which has to finish also on a
        // machine that stalls; the second one waits for the deadline.
        let control = LuaExecutionControl::new(ExecutionBudget {
            time_budget_ms: Some(2_000),
            ..ExecutionBudget::default()
        });
        control.start().unwrap();
        let original = control.deadline();
        control
            .block_on(&handle, tokio::time::sleep(Duration::from_millis(30)))
            .unwrap();
        assert_eq!(control.deadline(), original);
        assert!(control.query_budget().unwrap().time_budget_ms.unwrap() < 2_000);
        let dropped = Arc::new(AtomicBool::new(false));
        let guard = Dropped(dropped.clone());
        let err = control
            .block_on(&handle, async move {
                let _guard = guard;
                std::future::pending::<()>().await;
            })
            .unwrap_err();
        assert!(err.to_string().contains("time budget"));
        assert!(dropped.load(Ordering::SeqCst));
        assert!(
            control.query_budget().is_err(),
            "new callbacks must not reset an expired deadline"
        );
    })
    .await
    .unwrap();
}

/// The time is up from now on.
fn run_out(control: &LuaExecutionControl) {
    *control.0.deadline.lock().unwrap() = Some(Instant::now());
}

/// The time runs out in the middle of the call, whatever the clock says.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_write_is_answered_when_the_time_ran_out_meanwhile() {
    let handle = Handle::current();
    tokio::task::spawn_blocking(move || {
        let control = LuaExecutionControl::default();
        control.start().unwrap();
        let read = control.block_on(&handle, async { run_out(&control) });
        assert!(matches!(read, Err(ScriptStop::TimeBudget)), "{read:?}");
        let ended = control.finish();
        assert!(matches!(ended, Err(ScriptStop::TimeBudget)), "{ended:?}");

        control.start().unwrap();
        let written = control.block_on_write(&handle, async {
            run_out(&control);
            7
        });
        assert_eq!(written.unwrap(), 7);
        // Nothing is begun after it, neither a read nor a write.
        let begun = AtomicBool::new(false);
        let next = || async { begun.store(true, Ordering::SeqCst) };
        let read = control.block_on(&handle, next());
        assert!(matches!(read, Err(ScriptStop::TimeBudget)), "{read:?}");
        let written = control.block_on_write(&handle, next());
        assert!(
            matches!(written, Err(ScriptStop::TimeBudget)),
            "{written:?}"
        );
        assert!(!begun.load(Ordering::SeqCst));
    })
    .await
    .unwrap();
}

/// A script that comes to its end right after a write that was late is not.
#[tokio::test(flavor = "multi_thread")]
async fn a_script_that_has_written_ends_well_however_late() {
    let handle = Handle::current();
    tokio::task::spawn_blocking(move || {
        let control = LuaExecutionControl::default();
        control.start().unwrap();
        let written = control.block_on_write(&handle, async { run_out(&control) });
        written.unwrap();
        control.finish().unwrap();
    })
    .await
    .unwrap();
}
