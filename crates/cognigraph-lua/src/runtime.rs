use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;

use mlua::prelude::*;
use tokio::runtime::Handle;

use cognigraph_core::GraphBackend;

use crate::bindings::{self, ScriptHost};
use crate::failure::{EngineFault, Failed, innermost, is_memory_error};
use crate::raised::{Protected, Raised, Raiser, Witness, is_out_of_memory, script_line};
use crate::sandbox::{disable_jit, sandbox, script_libraries, verify_sandbox};
use crate::watch::Watch;
use crate::{
    LuaExecutionControl, ScriptError, ScriptFailure, ScriptStop, characters, host, insert, numbers,
    patterns, reentry, sort, values,
};

/// Sandboxed Lua engine for executing graph queries.
pub struct LuaEngine {
    lua: Lua,
    control: LuaExecutionControl,
    raiser: Raiser,
    witness: Witness,
    protected: Protected,
    /// The library's own, whatever a script puts in its place.
    seed: LuaFunction,
}

/// The global that holds the parameters of a script.
const PARAMS: &str = "params";

/// What the table and the message of an error a script raised may take, as
/// JSON text and as text, when they are sent on.
const MAX_RAISED_BYTES: usize = 64 << 10;

impl LuaEngine {
    /// Create a new sandboxed Lua engine without graph bindings.
    ///
    /// Suitable for pure computation scripts that don't need database access.
    pub fn new() -> Result<Self, ScriptError> {
        Self::with_control(LuaExecutionControl::default())
    }

    /// Create a new sandboxed Lua engine with graph primitives available.
    ///
    /// Exposes a `graph` global table. What a call works on comes by position;
    /// `options` is a table:
    /// - `graph.backend` and `graph.query_language` — `"native"` and `"cgql"`
    /// - `graph.null` and `graph.object(table?)` — a JSON null, and a table that
    ///   is an object also when it is empty
    /// - `graph.query(query, bind_vars?)` — execute parsed CGQL
    /// - `graph.get_document(collection, key)` — fetch a document
    /// - `graph.find_documents(collection, options?)` — list documents
    /// - `graph.create_document(collection, doc)` — create a document
    /// - `graph.update_document(collection, key, merge)` — merge into a document
    /// - `graph.replace_document(collection, key, doc)` — replace a document
    /// - `graph.delete_document(collection, key)` — delete a document
    /// - `graph.batch(ops)` — several writes, all or none
    /// - `graph.neighbors(vertex, options?)` — the edges of a vertex
    /// - `graph.traverse(vertex, options?)` — paths from a vertex
    /// - `graph.upsert_edge(from, to, relation_type, data?, options?)` — create
    ///   or update an edge
    /// - `graph.similarity(collection, vector, options?)` — vector search
    /// - `graph.text_search(collection, query, options?)` — BM25 text search
    /// - `graph.embed(text)` — the vector of a text, for `graph.similarity`
    /// - `graph.transaction(work)` — run a function whose reads and writes
    ///   count as one step
    pub fn with_backend(
        backend: Arc<dyn GraphBackend>,
        handle: Handle,
    ) -> Result<Self, ScriptError> {
        Self::with_backend_mode(backend, handle, false)
    }

    /// `allow_writes` enables mutation-capable graph bindings. Queries always
    /// use parsed CGQL under the same read/write permission and execution limits.
    pub fn with_backend_mode(
        backend: Arc<dyn GraphBackend>,
        handle: Handle,
        allow_writes: bool,
    ) -> Result<Self, ScriptError> {
        Self::with_backend_control(
            backend,
            handle,
            allow_writes,
            LuaExecutionControl::default(),
        )
    }

    /// All graph callbacks share the execution controls.
    pub fn with_backend_control(
        backend: Arc<dyn GraphBackend>,
        handle: Handle,
        allow_writes: bool,
        control: LuaExecutionControl,
    ) -> Result<Self, ScriptError> {
        Self::with_host(ScriptHost {
            backend,
            handle,
            allow_writes,
            control,
            embedder: None,
        })
    }

    /// Server entry point: everything the scripts may use.
    pub fn with_host(host: ScriptHost) -> Result<Self, ScriptError> {
        let build = || {
            let engine = Self::sandboxed(host.control.clone())?;
            bindings::install(&engine.lua, &engine.raiser, engine.protected.clone(), host)?;
            engine.limit_memory()?;
            Ok(engine)
        };
        build().map_err(ScriptError::engine)
    }

    pub fn with_control(control: LuaExecutionControl) -> Result<Self, ScriptError> {
        let build = || {
            let engine = Self::sandboxed(control)?;
            engine.limit_memory()?;
            Ok(engine)
        };
        build().map_err(ScriptError::engine)
    }

    fn sandboxed(control: LuaExecutionControl) -> LuaResult<Self> {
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
        // Library functions that work, or call back, in C, where the hook
        // never fires.
        let library = |name: &str| lua.globals().get::<LuaTable>(name);
        host::install(
            &lua,
            &library("string")?,
            control.clone(),
            patterns::FUNCTIONS,
        )?;
        let tables = library("table")?;
        host::install(&lua, &tables, control.clone(), sort::FUNCTIONS)?;
        insert::install(&lua, tables.get("insert")?, &tables, control.clone())?;
        characters::install(&lua, control.clone())?;
        reentry::guard(&lua, control.clone())?;
        let raiser = Raiser::new(&lua, control.clone())?;
        numbers::complete(&lua, &raiser)?;
        host::count_instructions(&lua, control.clone())?;
        let witness = Witness::new(&lua)?;
        Ok(Self {
            seed: library("math")?.get("randomseed")?,
            protected: Protected::new(&lua, witness.clone())?,
            witness,
            raiser,
            lua,
            control,
        })
    }

    /// A script may allocate what one CGQL query may keep, on top of what
    /// the finished engine holds before any script runs. The allocator
    /// refuses an allocation that would pass the ceiling before it is made.
    fn limit_memory(&self) -> LuaResult<()> {
        if let Some(bytes) = self.control.memory_limit() {
            let ceiling = usize::try_from(bytes)
                .unwrap_or(usize::MAX)
                .saturating_add(self.lua.used_memory());
            self.lua.set_memory_limit(ceiling)?;
        }
        Ok(())
    }

    /// How many instructions one execution may run, counted by the thousand;
    /// `None` is no limit. The default is
    /// [`DEFAULT_INSTRUCTION_LIMIT`](crate::DEFAULT_INSTRUCTION_LIMIT).
    pub fn set_instruction_limit(&self, limit: Option<u64>) {
        self.control.set_instruction_limit(limit);
    }

    /// Execute a Lua script and return the result as JSON.
    ///
    /// Resets the instruction counter before each execution so that the
    /// limit applies per-call rather than accumulating across calls. The
    /// chunk is named `script`, so errors locate the script as
    /// `script:LINE:` and never name this source file.
    pub fn execute(&self, script: &str) -> Result<serde_json::Value, ScriptError> {
        self.execute_with(script, &serde_json::Value::Null)
    }

    /// The same with values for the script, which reads them as the global
    /// `params`. Without any, that is an empty object, so a script can ask
    /// for a name that nobody gave.
    pub fn execute_with(
        &self,
        script: &str,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, ScriptError> {
        self.control.start()?;
        let prepare = || {
            self.lua.globals().raw_set(PARAMS, LuaValue::Nil)?;
            // LuaJIT does not collect when an allocation is refused, so what
            // an earlier script left behind would count against this one.
            self.lua.gc_collect()?;
            self.seed_random()
        };
        prepare().map_err(ScriptError::engine)?;
        let _watch = Watch::new(&self.lua, &self.control).map_err(ScriptError::engine)?;
        self.control.on_script_stack(|| {
            self.give(params).map_err(|failed| self.refused(failed))?;
            self.run(script)
        })
    }

    #[cfg(test)]
    pub(crate) fn instructions_between_looks(&self) -> i32 {
        let mut count = 0;
        let read = &mut count;
        // SAFETY: only reads the hook of a live state.
        unsafe {
            let outcome = self.lua.exec_raw::<()>((), move |state| {
                *read = mlua::ffi::lua_gethookcount(state);
            });
            outcome.unwrap();
        }
        count
    }

    /// Puts the parameters where the script finds them. They take of the
    /// memory it may use.
    fn give(&self, params: &serde_json::Value) -> Result<(), Failed> {
        let none = serde_json::json!({});
        let params = if params.is_null() { &none } else { params };
        let value = values::to_lua(&self.lua, &self.control, params)?;
        Ok(self.lua.globals().raw_set(PARAMS, value)?)
    }

    /// LuaJIT starts `math.random` from a fixed state, so without this every
    /// run would see the same numbers.
    fn seed_random(&self) -> LuaResult<()> {
        let seed = getrandom::u64().map_err(LuaError::external)?;
        // A whole number that a double holds exactly.
        self.seed.call((seed >> 11) as f64)
    }

    fn run(&self, script: &str) -> Result<serde_json::Value, ScriptError> {
        let chunk = self
            .lua
            .load(script)
            .set_name("=script")
            .set_mode(mlua::chunk::ChunkMode::Text)
            .into_function()
            .map_err(syntax_error)?;
        self.witness.clear();
        let run = AssertUnwindSafe(|| self.protected.run(&chunk));
        let outcome = match catch_unwind(run) {
            Ok(outcome) => {
                self.control.finish().map_err(|stop| self.stopped(stop))?;
                outcome.map_err(|error| self.refused(values::unread_result(error)))?
            }
            Err(payload) => match payload.downcast::<ExecutionStopped>() {
                Ok(stopped) => return Err(self.stopped(stopped.0)),
                Err(other) => resume_unwind(other),
            },
        };
        let values = outcome.map_err(|error| self.failure(error))?;
        values::result(&self.lua, &self.control, values).map_err(|failed| self.refused(failed))
    }

    fn stopped(&self, stop: ScriptStop) -> ScriptError {
        ScriptError {
            line: self.control.stopped_at(),
            ..ScriptError::from(stop)
        }
    }

    /// A failure met after the script, with what it left.
    fn refused(&self, failed: Failed) -> ScriptError {
        match failed {
            Failed::Raised(cause) => {
                let message = cause.to_string();
                ScriptError::new(cause.into(), message)
            }
            Failed::Stopped(stop) => self.stopped(stop),
            Failed::Thrown(error) => self.failure(error),
            Failed::Host(error) => ScriptError::engine(error),
        }
    }

    /// What a script failed with, from the error that left it.
    fn failure(&self, error: LuaValue) -> ScriptError {
        // Lua asks nobody when an allocation of its own is refused.
        let place = self.witness.take();
        if place.is_none() && is_out_of_memory(&error) {
            return ScriptError::from(ScriptStop::MemoryLimit);
        }
        let place = place.unwrap_or_default();
        let mut failed = match &error {
            LuaValue::Table(table) => match Raised::of(&self.lua, table) {
                Ok(Some(Raised { cause, line })) => {
                    let message = cause.to_string();
                    ScriptError {
                        line,
                        ..ScriptError::new(cause.into(), message)
                    }
                }
                Ok(None) => self.raised_table(table),
                Err(error) => ScriptError::engine(error),
            },
            LuaValue::Error(error) => host_error(error),
            other => {
                let text = text_of(other);
                ScriptError {
                    line: line_in(&text),
                    ..ScriptError::new(ScriptFailure::Script, format!("runtime error: {text}"))
                }
            }
        };
        failed.line = failed.line.or(place.line);
        failed.traceback = place.traceback;
        failed
    }

    /// A table the script raised: its `message` is the text and all of it the
    /// data, unless it has no JSON form or is too large.
    fn raised_table(&self, table: &LuaTable) -> ScriptError {
        let text = match table.raw_get::<LuaValue>("message") {
            Ok(message @ (LuaValue::String(_) | LuaValue::Integer(_) | LuaValue::Number(_))) => {
                text_of(&message)
            }
            _ => "the script raised a table".to_string(),
        };
        let value = LuaValue::Table(table.clone());
        let (raised, left_out) = match values::read(&self.lua, &self.control, "", "data", &value) {
            Ok(json) => {
                let size = cognigraph_core::json_text_len(&json);
                if size > MAX_RAISED_BYTES {
                    let reason = format!("{size} bytes, more than {MAX_RAISED_BYTES}");
                    (None, Some(reason))
                } else {
                    (Some(Box::new(json)), None)
                }
            }
            Err(Failed::Raised(cause)) => (None, Some(cause.to_string())),
            Err(failed) => return self.refused(failed),
        };
        let note = left_out.map_or(String::new(), |why| {
            format!(" (its data is left out: {why})")
        });
        ScriptError {
            raised,
            ..ScriptError::new(
                ScriptFailure::Script,
                format!("runtime error: {text}{note}"),
            )
        }
    }
}

fn syntax_error(error: LuaError) -> ScriptError {
    let LuaError::SyntaxError { message, .. } = &error else {
        return ScriptError::engine(error);
    };
    ScriptError {
        line: line_in(message),
        ..ScriptError::new(ScriptFailure::Syntax, error.to_string())
    }
}

/// An error that mlua raised for a Rust function.
fn host_error(error: &LuaError) -> ScriptError {
    if is_memory_error(error) {
        return ScriptError::from(ScriptStop::MemoryLimit);
    }
    if let Some(fault) = error.downcast_ref::<EngineFault>() {
        return ScriptError::new(ScriptFailure::Engine, fault.to_string());
    }
    ScriptError::new(ScriptFailure::Script, innermost(error).to_string())
}

/// The line at the start of an error text, as Lua and `error` write it. Each
/// time the text is raised again it gets one more, and the last is the oldest.
fn line_in(text: &str) -> Option<u32> {
    let (line, rest) = text.strip_prefix("script:")?.split_once(':')?;
    let line = line.parse().ok()?;
    Some(line_in(rest.trim_start()).unwrap_or(line))
}

/// What a raised value reads as.
fn text_of(value: &LuaValue) -> String {
    let text = match value {
        LuaValue::String(text) => text.to_string_lossy(),
        LuaValue::Nil => "nil".into(),
        LuaValue::Boolean(value) => value.to_string(),
        LuaValue::Integer(value) => value.to_string(),
        LuaValue::Number(value) => value.to_string(),
        other => format!("the script raised {}", crate::place::a_type(other)),
    };
    if text.len() <= MAX_RAISED_BYTES {
        return text;
    }
    let cut = (0..=MAX_RAISED_BYTES).rfind(|at| text.is_char_boundary(*at));
    format!("{}…", &text[..cut.unwrap_or(0)])
}

pub(crate) struct ExecutionStopped(ScriptStop);

/// Stop the script from inside a Rust function it called. The stop travels as
/// an unwind: mlua carries it across Lua frames, no `pcall` can catch it, and
/// `run` turns it back into the typed stop. Where LuaJIT loses it on the way,
/// the control still has it, and the next protected call raises it again.
pub(crate) fn stop_script(lua: &Lua, control: &LuaExecutionControl, stop: ScriptStop) -> ! {
    control.note_stop(stop, script_line(lua));
    resume_unwind(Box::new(ExecutionStopped(stop)))
}
