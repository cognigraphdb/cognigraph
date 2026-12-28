//! A write that ends after the time of the script, or after the request was
//! dropped: it was made, and the answer says so.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use cognigraph_lua::{LuaExecutionControl, ScriptError, ScriptFailure, ScriptStop};
use cognigraph_native::NativeBackend;
use cognigraph_query::ExecutionBudget;
use serde_json::{Value, json};

use crate::hooked::{Call, Hooked, Then};
use crate::meddler::{seed, stored};
use crate::support::Host;

/// The disk takes longer than the script may.
struct Slow {
    budget: Duration,
    wrote: Arc<AtomicBool>,
}

#[async_trait]
impl Then for Slow {
    async fn after(&mut self, call: Call, _: &NativeBackend) {
        if matches!(call, Call::Batch | Call::Create) {
            self.wrote.store(true, Ordering::SeqCst);
            // The time of the script began before this.
            std::thread::sleep(self.budget + Duration::from_millis(100));
        }
    }
}

/// How `script` ends when its first write outlasts its time, and the store it
/// wrote to. A machine that stalls can use the time up before the write: that
/// shows nothing about a late one, and is repeated with twice the time.
async fn writing_late(script: &str) -> (Host, Result<Value, ScriptError>) {
    let mut budget = Duration::from_millis(200);
    loop {
        let store = NativeBackend::new();
        seed(&store, "c", vec![json!({ "_key": "a", "n": 1 })]).await;
        let wrote = Arc::new(AtomicBool::new(false));
        let slow = Slow {
            budget,
            wrote: wrote.clone(),
        };
        let mut host = Host::on(Hooked::new(store, slow));
        host.control = LuaExecutionControl::new(ExecutionBudget {
            time_budget_ms: Some(budget.as_millis() as u64),
            ..ExecutionBudget::default()
        });
        let ended = host.run(script).await;
        if wrote.load(Ordering::SeqCst) || budget > Duration::from_secs(10) {
            return (host, ended);
        }
        budget *= 2;
    }
}

const ADD_ONE: &str = r#"graph.transaction(function()
    local n = graph.get_document("c", "a").n + 1
    graph.update_document("c", "a", { n = n })
    return { n = n }
end)"#;

#[tokio::test]
async fn a_commit_that_ends_late_is_answered() {
    let (host, ended) = writing_late(&format!("return {ADD_ONE}")).await;
    assert_eq!(ended.unwrap(), json!({ "n": 2 }));
    assert_eq!(stored(&host, "c", "a").await["n"], json!(2));
}

#[tokio::test]
async fn so_is_a_single_write() {
    let script = r#"return graph.create_document("c", { _key = "b" })"#;
    let (_, ended) = writing_late(script).await;
    assert_eq!(ended.unwrap()["_id"], json!("c/b"));
}

/// The script has no time left for anything else.
#[tokio::test]
async fn nothing_else_is_done_after_it() {
    for next in [
        r#"graph.create_document("c", { _key = "b" })"#,
        "while true do end",
    ] {
        let (host, ended) = writing_late(&format!("{ADD_ONE}\n{next}")).await;
        let error = ended.expect_err(next);
        assert!(
            matches!(
                error.failure,
                ScriptFailure::Stopped(ScriptStop::TimeBudget)
            ),
            "{next}: {error}"
        );
        assert_eq!(stored(&host, "c", "b").await, Value::Null, "{next}");
        assert_eq!(stored(&host, "c", "a").await["n"], json!(2), "{next}");
    }
}
