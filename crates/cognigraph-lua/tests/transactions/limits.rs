//! A script that ends inside a transaction, and what others can do meanwhile.

use std::sync::Arc;
use std::time::Duration;

use cognigraph_lua::{LuaEngine, LuaExecutionControl, ScriptFailure, ScriptHost, ScriptStop};
use cognigraph_query::ExecutionBudget;
use serde_json::json;
use tokio::sync::Notify;

use crate::meddler::{seed, stored};
use crate::support::Host;

async fn small() -> Host {
    let host = Host::empty();
    seed(&*host.store, "c", vec![json!({ "_key": "a", "n": 1 })]).await;
    host
}

fn within(budget: ExecutionBudget) -> LuaExecutionControl {
    LuaExecutionControl::new(budget)
}

#[tokio::test]
async fn a_script_that_is_stopped_writes_nothing() {
    let mut host = small().await;
    host.control = within(ExecutionBudget {
        time_budget_ms: Some(300),
        ..ExecutionBudget::default()
    });
    let error = host
        .error(
            r#"graph.transaction(function()
                graph.update_document("c", "a", { n = 2 })
                while true do end
            end)"#,
        )
        .await;
    assert!(
        matches!(
            error.failure,
            ScriptFailure::Stopped(ScriptStop::TimeBudget)
        ),
        "{error}"
    );
    assert_eq!(stored(&host, "c", "a").await["n"], json!(1));
}

/// The next script of the same engine is not in the transaction that the
/// stopped one had open.
#[tokio::test]
async fn a_stop_closes_the_transaction() {
    let host = small().await;
    let engine_host = ScriptHost {
        backend: host.store.clone(),
        handle: tokio::runtime::Handle::current(),
        allow_writes: true,
        control: within(ExecutionBudget::default()),
        embedder: None,
    };
    tokio::task::spawn_blocking(move || {
        let engine = LuaEngine::with_host(engine_host).unwrap();
        engine.set_instruction_limit(Some(100_000));
        let stopped = engine.execute(
            r#"graph.transaction(function()
                graph.update_document("c", "a", { n = 2 })
                while true do end
            end)"#,
        );
        assert!(matches!(
            stopped.unwrap_err().failure,
            ScriptFailure::Stopped(ScriptStop::InstructionLimit)
        ));
        engine
            .execute(r#"graph.update_document("c", "a", { m = 3 })"#)
            .unwrap();
    })
    .await
    .unwrap();
    let doc = stored(&host, "c", "a").await;
    assert_eq!((&doc["n"], &doc["m"]), (&json!(1), &json!(3)));
}

/// The writes wait in the server's memory, not in the script's.
#[tokio::test]
async fn waiting_writes_count_toward_the_memory_limit() {
    let mut host = small().await;
    host.control = within(ExecutionBudget {
        max_memory_bytes: Some(8 << 20),
        ..ExecutionBudget::default()
    });
    let script = |size: usize| {
        format!(
            r#"local text = string.rep("x", {size})
            graph.transaction(function()
                for n = 1, 100 do graph.create_document("big", {{ text = text }}) end
            end)"#
        )
    };
    let error = host.error(&script(1 << 20)).await;
    assert!(
        matches!(
            error.failure,
            ScriptFailure::Stopped(ScriptStop::MemoryLimit)
        ),
        "{error}"
    );
    assert_eq!(host.store.list_collections().await.unwrap().len(), 1);
    host.answer(&script(1 << 10)).await;
    assert_eq!(host.store.document_count("big").await.unwrap(), Some(100));
}

/// Nothing is read after the last write, so it is weighed by itself, together
/// with what was read before it.
#[tokio::test]
async fn the_last_write_must_fit_too() {
    let mut host = small().await;
    host.control = within(ExecutionBudget {
        max_memory_bytes: Some(8 << 20),
        ..ExecutionBudget::default()
    });
    // A text of 1 MiB is kept twice: as it will be written and as a read will
    // show it. A collection that was read takes some 650 bytes.
    let script = |reads: usize, texts: usize| {
        format!(
            r#"local text = string.rep("x", 2^20)
            local texts = {{}}
            for n = 1, {texts} do texts[n] = text end
            graph.transaction(function()
                for n = 1, {reads} do graph.get_document("r" .. n, "k") end
                graph.create_document("big", {{ texts = texts }})
            end)"#
        )
    };
    for (reads, texts, fits) in [
        (0, 3, true),
        (0, 5, false),
        (5_000, 1, true),
        (5_000, 3, false),
    ] {
        host.store.drop_collection("big").await.unwrap();
        let name = format!("{reads} reads and {texts} MiB");
        if fits {
            host.answer(&script(reads, texts)).await;
        } else {
            let failure = host.error(&script(reads, texts)).await.failure;
            assert!(
                matches!(failure, ScriptFailure::Stopped(ScriptStop::MemoryLimit)),
                "{name}: {failure:?}"
            );
        }
        let count = host.store.document_count("big").await.unwrap();
        assert_eq!(count.unwrap_or(0), usize::from(fits), "{name}");
    }
}

/// What a transaction reads is remembered until it ends, in the server's
/// memory as well.
#[tokio::test]
async fn noted_reads_count_toward_the_memory_limit() {
    let mut host = small().await;
    host.control = within(ExecutionBudget {
        max_memory_bytes: Some(8 << 20),
        ..ExecutionBudget::default()
    });
    let reads = |many: usize, key: &str| {
        format!(
            r#"local long = string.rep("k", 100000)
            return graph.transaction(function()
                local n = 0
                for i = 1, {many} do
                    if graph.get_document({key}) == nil then n = n + 1 end
                end
                return n
            end)"#
        )
    };
    // However long the keys are, and however many.
    let long = reads(2_000, r#""c", long .. i"#);
    assert_eq!(host.answer(&long).await, json!(2_000));
    let many = reads(50_000, r#""c", "k" .. i"#);
    assert_eq!(host.answer(&many).await, json!(50_000));
    for (name, script) in [
        ("many collections", reads(1_000_000, r#""c" .. i, "k""#)),
        ("long names", reads(1_000, r#"long .. i, "k""#)),
        (
            "one query",
            r#"local many = {}
            for i = 1, 50000 do many[i] = i end
            graph.transaction(function()
                graph.query('FOR i IN @many RETURN DOCUMENT(CONCAT("c", i, "/k"))',
                            { many = many })
            end)"#
                .to_string(),
        ),
    ] {
        let error = host.error(&script).await;
        assert!(
            matches!(
                error.failure,
                ScriptFailure::Stopped(ScriptStop::MemoryLimit)
            ),
            "{name}: {error}"
        );
    }
}

/// A document takes its memory once, however often it is written.
#[tokio::test]
async fn a_document_that_is_written_again_is_counted_once() {
    let mut host = small().await;
    host.control = within(ExecutionBudget {
        max_memory_bytes: Some(8 << 20),
        ..ExecutionBudget::default()
    });
    host.answer(
        r#"graph.transaction(function()
            graph.update_document("c", "a", { text = string.rep("x", 200000) })
            for n = 1, 1000 do graph.update_document("c", "a", { n = n }) end
        end)"#,
    )
    .await;
    assert_eq!(stored(&host, "c", "a").await["n"], json!(1000));
}

/// A function that is still running holds nothing that others need: they
/// write the very document it has read, and it runs again.
#[tokio::test(flavor = "multi_thread")]
async fn others_are_served_while_it_runs() {
    let mut host = small().await;
    let (reached, go_on) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let (tell, wait) = (reached.clone(), go_on.clone());
    host.embedder = Some(Arc::new(move |_| {
        let (tell, wait) = (tell.clone(), wait.clone());
        Box::pin(async move {
            tell.notify_one();
            wait.notified().await;
            Ok(vec![1.0])
        })
    }));
    let running = {
        let host = host.clone();
        tokio::spawn(async move {
            host.answer(
                r#"return graph.transaction(function()
                    local n = graph.get_document("c", "a").n
                    graph.update_document("c", "a", { n = n + 1 })
                    graph.embed("wait")
                    return n
                end)"#,
            )
            .await
        })
    };
    let soon = Duration::from_secs(20);
    tokio::time::timeout(soon, reached.notified())
        .await
        .unwrap();
    // Before it goes on, and only then is it told to.
    let write = host.store.update_document("c", "a", json!({ "n": 40 }));
    let written = tokio::time::timeout(soon, write).await;
    assert_eq!(written.unwrap().unwrap()["n"], json!(40));
    assert_eq!(stored(&host, "c", "a").await["n"], json!(40));
    go_on.notify_one();
    tokio::time::timeout(soon, reached.notified())
        .await
        .unwrap();
    go_on.notify_one();
    let answer = tokio::time::timeout(soon, running).await;
    assert_eq!(answer.unwrap().unwrap(), json!(40));
    assert_eq!(stored(&host, "c", "a").await["n"], json!(41));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_request_writes_nothing() {
    let mut host = small().await;
    let reached = Arc::new(Notify::new());
    let tell = reached.clone();
    host.embedder = Some(Arc::new(move |_| {
        tell.notify_one();
        Box::pin(std::future::pending())
    }));
    let running = {
        let host = host.clone();
        tokio::spawn(async move {
            host.run(
                r#"graph.transaction(function()
                    graph.update_document("c", "a", { n = 2 })
                    graph.embed("wait")
                end)"#,
            )
            .await
        })
    };
    let soon = Duration::from_secs(20);
    tokio::time::timeout(soon, reached.notified())
        .await
        .unwrap();
    host.control.cancel();
    let ended = tokio::time::timeout(soon, running).await;
    assert!(ended.unwrap().unwrap().is_err());
    assert_eq!(stored(&host, "c", "a").await["n"], json!(1));
}
