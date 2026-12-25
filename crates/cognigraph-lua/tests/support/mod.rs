//! Shared by the tests: a bound on what may never return, and a store with
//! scripts running on it.

#![allow(dead_code, reason = "each test uses what it needs")]

pub mod stores;

use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use cognigraph_core::GraphBackend;
use cognigraph_lua::{Embedder, LuaEngine, LuaExecutionControl, ScriptError, ScriptHost};
use cognigraph_native::NativeBackend;
use serde_json::Value;

/// What `work` returns, or a failure when it is still running at `bound`:
/// the defects these tests guard against do not fail, they never return.
pub fn finishes<T: Send + 'static>(
    name: &str,
    bound: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (done, finished) = mpsc::channel();
    let worker = thread::spawn(move || {
        let _ = done.send(work());
    });
    match finished.recv_timeout(bound) {
        Ok(answer) => answer,
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("{name}: still running after {bound:?}"),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            std::panic::resume_unwind(worker.join().unwrap_err())
        }
    }
}

/// A store and what scripts on it may do.
#[derive(Clone)]
pub struct Host {
    pub store: Arc<dyn GraphBackend>,
    pub allow_writes: bool,
    pub embedder: Option<Embedder>,
    pub control: LuaExecutionControl,
}

impl Host {
    pub fn on(store: Arc<dyn GraphBackend>) -> Self {
        Self {
            store,
            allow_writes: true,
            embedder: None,
            control: LuaExecutionControl::default(),
        }
    }

    pub fn empty() -> Self {
        Self::on(Arc::new(NativeBackend::new()))
    }

    pub fn read_only(mut self) -> Self {
        self.allow_writes = false;
        self
    }

    pub async fn run(&self, script: &str) -> Result<Value, ScriptError> {
        self.run_with(script, Value::Null).await
    }

    pub async fn run_with(&self, script: &str, params: Value) -> Result<Value, ScriptError> {
        let host = ScriptHost {
            backend: self.store.clone(),
            handle: tokio::runtime::Handle::current(),
            allow_writes: self.allow_writes,
            control: self.control.clone(),
            embedder: self.embedder.clone(),
        };
        let script = script.to_string();
        let run = move || {
            let engine = LuaEngine::with_host(host).unwrap();
            engine.execute_with(&script, &params)
        };
        tokio::task::spawn_blocking(run).await.unwrap()
    }

    pub async fn answer(&self, script: &str) -> Value {
        match self.run(script).await {
            Ok(value) => value,
            Err(error) => panic!("{script}: {error}\n{:?}", error.traceback),
        }
    }

    pub async fn error(&self, script: &str) -> ScriptError {
        match self.run(script).await {
            Ok(value) => panic!("{script}: returned {value}"),
            Err(error) => error,
        }
    }
}
