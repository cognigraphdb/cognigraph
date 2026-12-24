use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;

use mlua::prelude::*;
use tokio::runtime::Handle;

use cognigraph_core::GraphBackend;

use crate::{LuaExecutionControl, bindings};

/// Sandboxed Lua engine for executing graph queries.
pub struct LuaEngine {
    lua: Lua,
    control: LuaExecutionControl,
}

impl LuaEngine {
    /// Create a new sandboxed Lua engine without graph bindings.
    ///
    /// Suitable for pure computation scripts that don't need database access.
    pub fn new() -> Result<Self, mlua::Error> {
        Self::with_control(LuaExecutionControl::default())
    }

    /// Create a new sandboxed Lua engine with graph primitives available.
    ///
    /// Exposes a `graph` global table with functions:
    /// - `graph.null` and `graph.object(table?)` — a JSON null, and a table that
    ///   is an object also when it is empty
    /// - `graph.query(cgql, bind_vars)` — execute parsed CGQL when supported
    /// - `graph.get_document(collection, key)` — fetch a document
    /// - `graph.find_documents(collection, opts)` — list documents
    /// - `graph.create_document(collection, doc)` — create a document
    /// - `graph.delete_document(collection, key)` — delete a document
    /// - `graph.neighbors(vertex_id, direction?, collection?)` — get adjacent edges
    /// - `graph.traverse(start_vertex, opts)` — multi-hop graph traversal
    /// - `graph.upsert_edge(from, to, type, data?, collection?)` — create/update edge
    /// - `graph.similarity(collection, vector, opts)` — vector similarity search
    pub fn with_backend(
        backend: Arc<dyn GraphBackend>,
        handle: Handle,
    ) -> Result<Self, mlua::Error> {
        Self::with_backend_mode(backend, handle, false)
    }

    /// `allow_writes` enables mutation-capable graph bindings. Queries always
    /// use parsed CGQL under the same read/write permission and execution limits.
    pub fn with_backend_mode(
        backend: Arc<dyn GraphBackend>,
        handle: Handle,
        allow_writes: bool,
    ) -> Result<Self, mlua::Error> {
        Self::with_backend_control(
            backend,
            handle,
            allow_writes,
            LuaExecutionControl::default(),
        )
    }

    /// Server entry point: all graph callbacks share execution controls.
    pub fn with_backend_control(
        backend: Arc<dyn GraphBackend>,
        handle: Handle,
        allow_writes: bool,
        control: LuaExecutionControl,
    ) -> Result<Self, mlua::Error> {
        let engine = Self::sandboxed(control.clone())?;
        bindings::register_graph_bindings_with_control(
            &engine.lua,
            backend,
            handle,
            allow_writes,
            control,
        )?;
        engine.limit_memory()?;
        Ok(engine)
    }

    pub fn with_control(control: LuaExecutionControl) -> Result<Self, mlua::Error> {
        let engine = Self::sandboxed(control)?;
        engine.limit_memory()?;
        Ok(engine)
    }

    fn sandboxed(control: LuaExecutionControl) -> Result<Self, mlua::Error> {
        // Resource termination must propagate past Lua pcall/xpcall.
        //
        // `io`, `os`, `package`, `debug` and `ffi` are never loaded.
        // Hiding their globals is not a boundary: the package library also
        // registers `module()`, which reaches every loaded library through
        // the registry. `jit` is loaded only so that it can be switched off,
        // and is then removed from the globals and from the registry.
        let lua = Lua::new_with(
            script_libraries() | mlua::StdLib::JIT,
            mlua::LuaOptions::default().catch_rust_panics(false),
        )?;
        disable_jit(&lua)?;
        sandbox(&lua)?;
        verify_sandbox(&lua)?;
        // LuaJIT's pattern functions run in C, where the hook never fires.
        crate::patterns::install(&lua, &lua.globals().get("string")?, control.clone())?;
        let hook_control = control.clone();
        lua.set_global_hook(
            mlua::HookTriggers::new().every_nth_instruction(1_000),
            move |_, _| {
                if let Err(error) = hook_control.tick() {
                    // mlua transports Rust unwinds safely across Lua callbacks.
                    // A typed unwind is caught only at execute's host boundary,
                    // so a script cannot catch its resource limit and continue.
                    stop_script(error);
                }
                Ok(mlua::VmState::Continue)
            },
        )?;
        guard_coroutine_resume(&lua, control.clone())?;
        Ok(Self { lua, control })
    }

    /// A script may allocate what one CGQL query may keep, on top of what
    /// the finished engine holds before any script runs. The allocator
    /// refuses an allocation that would pass the ceiling before it is made.
    fn limit_memory(&self) -> mlua::Result<()> {
        if let Some(bytes) = self.control.memory_limit() {
            let ceiling = usize::try_from(bytes)
                .unwrap_or(usize::MAX)
                .saturating_add(self.lua.used_memory());
            self.lua.set_memory_limit(ceiling)?;
        }
        Ok(())
    }

    /// Set custom instruction limit (default: 1,000,000).
    pub fn set_instruction_limit(&self, limit: u32) {
        self.control.set_instruction_limit(limit);
    }

    /// Execute a Lua script and return the result as JSON.
    ///
    /// Resets the instruction counter before each execution so that the
    /// limit applies per-call rather than accumulating across calls. The
    /// chunk is named `script`, so errors locate the script as
    /// `script:LINE:` and never name this source file.
    pub fn execute(&self, script: &str) -> Result<serde_json::Value, mlua::Error> {
        self.control.start()?;
        // LuaJIT does not collect when an allocation is refused, so what an
        // earlier script left behind would count against this one.
        self.lua.gc_collect()?;
        self.run(script).map_err(memory_stop)
    }

    fn run(&self, script: &str) -> Result<serde_json::Value, mlua::Error> {
        let result = catch_unwind(AssertUnwindSafe(|| {
            self.lua
                .load(script)
                .set_name("=script")
                .set_mode(mlua::chunk::ChunkMode::Text)
                .eval::<mlua::MultiValue>()
        }));
        let values = match result {
            Ok(result) => {
                self.control.check()?;
                result?
            }
            Err(payload) => match payload.downcast::<ExecutionStopped>() {
                Ok(stopped) => {
                    // The control holds the typed stop; the text is a fallback.
                    self.control.check()?;
                    return Err(mlua::Error::external(stopped.0));
                }
                Err(other) => resume_unwind(other),
            },
        };
        crate::values::result(&self.lua, &self.control, values)
    }
}

/// Answer an allocation the memory ceiling refused as a stop. The next
/// execution collects what the script built.
fn memory_stop(error: mlua::Error) -> mlua::Error {
    if is_memory_error(&error) {
        mlua::Error::external(crate::ScriptStop::MemoryLimit)
    } else {
        error
    }
}

/// A refused allocation, raised in the script or in a binding it called.
fn is_memory_error(error: &mlua::Error) -> bool {
    match error {
        mlua::Error::MemoryError(_) => true,
        mlua::Error::CallbackError { cause, .. } | mlua::Error::WithContext { cause, .. } => {
            is_memory_error(cause)
        }
        _ => false,
    }
}

/// The standard libraries a script may use. LuaJIT's base library, which mlua
/// always opens, already provides `coroutine`.
fn script_libraries() -> mlua::StdLib {
    mlua::StdLib::TABLE | mlua::StdLib::STRING | mlua::StdLib::BIT | mlua::StdLib::MATH
}

/// Library tables that may stay registered in the Lua registry.
const LOADED_LIBRARIES: [&str; 6] = ["_G", "coroutine", "table", "string", "bit", "math"];

/// Globals that must not exist: `print`, which writes to the server's
/// standard output, process, file and library access, the debug
/// and JIT controls, every way to compile or load code at run time, and the
/// garbage collector's controls.
///
/// LuaJIT runs a `__gc` finalizer with hooks switched off, so no
/// limit reaches the code inside one. `newproxy` is the only way a script
/// could create an object whose finalizer it writes: tables do not have
/// finalizers in Lua 5.1, and the userdata a script can hold (a host error
/// caught by `pcall`, an integer beyond ±2^53 read from a document) have
/// closed metatables. `collectgarbage` and
/// `gcinfo` go with it: a script has no business steering the collector.
const FORBIDDEN_GLOBALS: [&str; 16] = [
    "print",
    "newproxy",
    "collectgarbage",
    "gcinfo",
    "os",
    "io",
    "package",
    "require",
    "module",
    "debug",
    "jit",
    "ffi",
    "load",
    "loadstring",
    "loadfile",
    "dofile",
];

/// Remove dangerous functions from the Lua environment and forget every
/// library that is not on the allow-list.
fn sandbox(lua: &Lua) -> Result<(), mlua::Error> {
    let globals = lua.globals();
    for name in FORBIDDEN_GLOBALS {
        globals.raw_set(name, mlua::Value::Nil)?;
    }
    // `_LOADED` and `_PRELOAD` are what `require` and `module` consult. No
    // script can reach them without the package or debug library, but nothing
    // outside the allow-list may be left there either.
    for registry_table in ["_LOADED", "_PRELOAD"] {
        let mlua::Value::Table(table) = lua.named_registry_value::<mlua::Value>(registry_table)?
        else {
            continue;
        };
        let mut names = Vec::new();
        for pair in table.pairs::<mlua::Value, mlua::Value>() {
            names.push(pair?.0);
        }
        for name in names {
            let allowed = registry_table == "_LOADED"
                && matches!(&name, mlua::Value::String(text)
                    if text.to_str().is_ok_and(|text| LOADED_LIBRARIES.contains(&&*text)));
            if !allowed {
                table.raw_set(name, mlua::Value::Nil)?;
            }
        }
    }
    Ok(())
}

/// Fail engine construction if anything forbidden is still reachable.
fn verify_sandbox(lua: &Lua) -> Result<(), mlua::Error> {
    let globals = lua.globals();
    for name in FORBIDDEN_GLOBALS {
        if !matches!(globals.raw_get::<mlua::Value>(name)?, mlua::Value::Nil) {
            return Err(mlua::Error::external(format!(
                "Lua sandbox left `{name}` reachable"
            )));
        }
    }
    for registry_table in ["_LOADED", "_PRELOAD"] {
        let mlua::Value::Table(table) = lua.named_registry_value::<mlua::Value>(registry_table)?
        else {
            continue;
        };
        for pair in table.pairs::<mlua::Value, mlua::Value>() {
            let name = pair?.0;
            let allowed = registry_table == "_LOADED"
                && matches!(&name, mlua::Value::String(text)
                    if text.to_str().is_ok_and(|text| LOADED_LIBRARIES.contains(&&*text)));
            if !allowed {
                return Err(mlua::Error::external(format!(
                    "Lua sandbox left a library registered in {registry_table}"
                )));
            }
        }
    }
    Ok(())
}

/// Disable JIT compilation so that instruction-count hooks fire reliably.
///
/// LuaJIT's JIT compiler can bypass debug hooks for tight loops, which
/// would allow `while true do end` to run forever despite the limit.
fn disable_jit(lua: &Lua) -> mlua::Result<()> {
    let jit: LuaTable = lua.globals().get("jit")?;
    jit.get::<LuaFunction>("off")?.call::<()>(())?;
    if jit.get::<LuaFunction>("status")?.call::<bool>(())? {
        return Err(mlua::Error::external("Cannot disable LuaJIT"));
    }
    Ok(())
}

/// Make a resource stop that lands inside a coroutine reach the host.
///
/// The stop travels as an unwind. mlua's `pcall` and `xpcall` let it
/// pass, but `coroutine.resume` is LuaJIT's own and hands it back to the
/// script as `false, <error>`, after which the script could carry on. The
/// replacement asks the control after every resume and raises the stop again
/// in the resuming thread, level by level, until it leaves the main chunk.
/// `coroutine.wrap` needs no guard: it raises in its caller, where the same
/// rules apply. The original function stays in a closure no script can read.
fn guard_coroutine_resume(lua: &Lua, control: LuaExecutionControl) -> mlua::Result<()> {
    let guard = lua.create_function(move |_, results: mlua::MultiValue| {
        if let Err(error) = control.check() {
            stop_script(error);
        }
        Ok(results)
    })?;
    lua.load(
        "local resume, guard = coroutine.resume, ...\n\
         coroutine.resume = function(...) return guard(resume(...)) end",
    )
    .set_name("=coroutine guard")
    .set_mode(mlua::chunk::ChunkMode::Text)
    .call::<()>(guard)
}

pub(crate) struct ExecutionStopped(String);

/// Stop the script from inside a hook or a Rust function it called. The stop
/// travels as an unwind: mlua carries it across Lua frames, no `pcall` can
/// catch it, and `run` turns it back into the control's typed stop.
pub(crate) fn stop_script(error: mlua::Error) -> ! {
    resume_unwind(Box::new(ExecutionStopped(error.to_string())))
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
