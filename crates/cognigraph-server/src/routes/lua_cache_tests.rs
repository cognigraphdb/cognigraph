//! Cached search results are cleared after a script that tried to write, and
//! only after one.

use std::sync::Arc;
use std::time::Duration;

use cognigraph_auth::Role;
use cognigraph_cache::{CacheConfig, InMemoryCache};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::json;

use super::*;
use crate::test_faults::FaultyBackend;

async fn state() -> (AppState, Arc<FaultyBackend>) {
    let backend = Arc::new(FaultyBackend::new(NativeBackend::new()));
    for key in ["a", "b", "c"] {
        backend
            .create_document("notes", json!({"_key": key, "n": 1}))
            .await
            .unwrap();
    }
    let mut state = AppState::new_shared(backend.clone());
    state.cache = Some(Arc::new(InMemoryCache::new(CacheConfig::default())));
    state.lua_instruction_limit = Some(5_000_000);
    (state, backend)
}

async fn run(state: &AppState, role: Role, script: &str) -> Result<serde_json::Value, AppError> {
    let user = User {
        key: "caller".into(),
        username: "caller".into(),
        role,
        tenant: "default".into(),
    };
    execute_script(
        State(state.clone()),
        Some(Extension(user)),
        Json(ExecuteRequest {
            script: script.into(),
            ..Default::default()
        }),
    )
    .await
    .map(|answer| answer.json())
}

fn generation(state: &AppState) -> u64 {
    state.cache.as_ref().unwrap().result_generation()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_that_tries_no_write_leaves_the_cache_for_every_role() {
    let (state, _) = state().await;
    let before = generation(&state);
    for role in [Role::Admin, Role::Editor, Role::ScriptRunner] {
        for script in [
            "return 1",
            r#"return graph.get_document("notes", "a")"#,
            r#"return graph.query("FOR n IN notes RETURN n.n")"#,
            // Described, not done.
            r#"return graph.query('EXPLAIN REMOVE "a" IN notes')"#,
        ] {
            run(&state, role, script).await.unwrap();
        }
        for script in [
            "error('no')",
            "while true do end",
            "return (",
            // Refused before anything is written.
            r#"graph.create_document("notes", { 1, name = 2 })"#,
            r#"graph.query('UPDATE "a" WITH { n: @n } IN notes')"#,
        ] {
            run(&state, role, script).await.unwrap_err();
        }
        assert_eq!(generation(&state), before, "{role:?}");
    }
    // A caller who may not write has tried nothing either.
    for script in [
        r#"graph.create_document("notes", {})"#,
        r#"graph.query('REMOVE "a" IN notes')"#,
        r#"graph.batch({})"#,
    ] {
        run(&state, Role::ScriptRunner, script).await.unwrap_err();
    }
    assert_eq!(generation(&state), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_kind_of_write_clears_the_cache_however_the_script_ends() {
    let writes = [
        r#"graph.create_document("notes", { n = 2 })"#,
        r#"graph.update_document("notes", "a", { n = 2 })"#,
        r#"graph.replace_document("notes", "a", { n = 3 })"#,
        r#"graph.delete_document("notes", "nobody")"#,
        r#"graph.upsert_edge("notes/a", "notes/b", "next")"#,
        r#"graph.batch({ { op = "update", collection = "notes", key = "a", merge = { n = 4 } } })"#,
        r#"graph.query('UPDATE "a" WITH { n: 5 } IN notes')"#,
    ];
    let (state, faults) = state().await;
    faults.panic_gets("panics", true);
    for write in writes {
        for (ending, succeeds) in [
            ("", true),
            ("error('after the write')", false),
            ("while true do end", false),
            (r#"graph.get_document("panics", "x")"#, false),
        ] {
            let before = generation(&state);
            let answer = run(&state, Role::Editor, &format!("{write} {ending}")).await;
            assert_eq!(answer.is_ok(), succeeds, "{write} {ending}: {answer:?}");
            assert!(generation(&state) > before, "{write} {ending}");
        }
    }
    // The write itself failed, and may have written something first.
    for write in [
        r#"pcall(graph.update_document, "notes", "nobody", { n = 1 })"#,
        r#"graph.query('UPDATE "nobody" WITH { n: 1 } IN notes')"#,
    ] {
        let before = generation(&state);
        run(&state, Role::Editor, write).await.ok();
        assert!(generation(&state) > before, "{write}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_script_clears_the_cache_only_if_it_wrote() {
    let (mut state, _) = state().await;
    state.lua_instruction_limit = None;
    for (first, clears) in [
        (r#"graph.create_document("notes", { n = 2 })"#, true),
        (r#"graph.get_document("notes", "a")"#, false),
    ] {
        let before = generation(&state);
        let slots = state.cgql_slots.limit();
        let script = format!("{first} while true do end");
        let running = {
            let state = state.clone();
            tokio::spawn(async move { run(&state, Role::Editor, &script).await })
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(state.cgql_slots.free(), slots - 1);
        assert_eq!(generation(&state), before);
        running.abort();
        while state.cgql_slots.free() < slots {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // The slot is free a moment before the results are cleared.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(generation(&state) > before, clears, "{first}");
    }
}

/// Only the caller's tenant is affected.
#[tokio::test(flavor = "multi_thread")]
#[cfg(feature = "enterprise")]
async fn a_write_clears_the_results_of_its_tenant() {
    use crate::tenancy::{CURRENT_TENANT, RoutedBackend, RoutedCache, TenantRegistry};
    use cognigraph_cache::QueryCache;

    let config = CacheConfig::default();
    let registry = Arc::new(TenantRegistry::new(
        Box::new(|_| Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)),
        Some(config.clone()),
    ));
    let cache = Arc::new(RoutedCache::new(registry.clone(), config));
    let mut state = AppState::new_shared(Arc::new(RoutedBackend::new(registry)));
    state.cache = Some(cache.clone());
    let in_tenant = |tenant: &'static str, script: &'static str| {
        let (state, cache) = (state.clone(), cache.clone());
        CURRENT_TENANT.scope(tenant.into(), async move {
            run(&state, Role::Editor, script).await.unwrap();
            cache.result_generation()
        })
    };
    let read = "return 1";
    let write = r#"graph.create_document("notes", { n = 1 })"#;
    let (acme, other) = (
        in_tenant("acme", read).await,
        in_tenant("other", read).await,
    );
    assert!(in_tenant("acme", write).await > acme);
    assert_eq!(in_tenant("other", read).await, other);
}
