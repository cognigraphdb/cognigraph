//! A write that ends after the time of the script, or after the request was
//! dropped: it was made, and the answer says so.

use std::time::Duration;

use async_trait::async_trait;
use cognigraph_lua::{LuaExecutionControl, ScriptFailure, ScriptStop};
use cognigraph_native::NativeBackend;
use cognigraph_query::ExecutionBudget;
use serde_json::{Value, json};

use crate::hooked::{Call, Hooked, Then};
use crate::meddler::{seed, stored};
use crate::support::Host;

const BUDGET: Duration = Duration::from_millis(400);

/// The disk takes longer than the script may.
struct Slow;

#[async_trait]
impl Then for Slow {
    async fn after(&mut self, call: Call, _: &NativeBackend) {
        if matches!(call, Call::Batch | Call::Create) {
            std::thread::sleep(BUDGET + Duration::from_millis(100));
        }
    }
}

async fn slow() -> Host {
    let store = NativeBackend::new();
    seed(&store, "c", vec![json!({ "_key": "a", "n": 1 })]).await;
    let mut host = Host::on(Hooked::new(store, Slow));
    host.control = LuaExecutionControl::new(ExecutionBudget {
        time_budget_ms: Some(BUDGET.as_millis() as u64),
        ..ExecutionBudget::default()
    });
    host
}

const ADD_ONE: &str = r#"graph.transaction(function()
    local n = graph.get_document("c", "a").n + 1
    graph.update_document("c", "a", { n = n })
    return { n = n }
end)"#;

#[tokio::test]
async fn a_commit_that_ends_late_is_answered() {
    let host = slow().await;
    let answer = host.answer(&format!("return {ADD_ONE}")).await;
    assert_eq!(answer, json!({ "n": 2 }));
    assert_eq!(stored(&host, "c", "a").await["n"], json!(2));
}

#[tokio::test]
async fn so_is_a_single_write() {
    let host = slow().await;
    let answer = host
        .answer(r#"return graph.create_document("c", { _key = "b" })"#)
        .await;
    assert_eq!(answer["_id"], json!("c/b"));
}

/// The script has no time left for anything else.
#[tokio::test]
async fn nothing_else_is_done_after_it() {
    let host = slow().await;
    for next in [
        r#"graph.create_document("c", { _key = "b" })"#,
        "while true do end",
    ] {
        let error = host.error(&format!("{ADD_ONE}\n{next}")).await;
        assert!(
            matches!(
                error.failure,
                ScriptFailure::Stopped(ScriptStop::TimeBudget)
            ),
            "{next}: {error}"
        );
        assert_eq!(stored(&host, "c", "b").await, Value::Null, "{next}");
    }
    assert_eq!(stored(&host, "c", "a").await["n"], json!(3));
}
