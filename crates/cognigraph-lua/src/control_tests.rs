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
