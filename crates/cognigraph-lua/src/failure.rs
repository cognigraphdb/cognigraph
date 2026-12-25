//! Why a script failed: what a binding fails with, and what the host that ran
//! the script is told.

use cognigraph_core::CogniGraphError;
use mlua::prelude::*;

/// Why the host stopped a script before it finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptStop {
    InstructionLimit,
    TimeBudget,
    /// The script's Lua state reached its memory ceiling.
    MemoryLimit,
    /// Calls that nest through library functions used the script's stack.
    CallDepth,
    /// The request that ran the script was dropped.
    Cancelled,
}

impl std::fmt::Display for ScriptStop {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InstructionLimit => "Script exceeded instruction limit",
            Self::TimeBudget => "Script exceeded time budget",
            Self::MemoryLimit => "Script exceeded memory limit",
            Self::CallDepth => "Script nests calls through library functions too deeply",
            Self::Cancelled => "Script execution cancelled",
        })
    }
}

impl std::error::Error for ScriptStop {}

/// What a binding fails with, and a script can catch.
#[derive(Debug, Clone)]
pub(crate) enum Cause {
    /// The binding needs a scope that the caller does not hold.
    Denied {
        operation: &'static str,
        required_scope: &'static str,
    },
    /// The store, a query or a provider refused or failed.
    Binding {
        operation: &'static str,
        error: Box<CogniGraphError>,
    },
    /// A value or a call that cannot be used; the text says which.
    Misuse(String),
    /// The memory ceiling refused what the binding needed.
    Memory,
}

impl Cause {
    /// The name a script can test for: the `code` that HTTP answers for the
    /// same error, where it has one.
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Denied { .. } => "forbidden",
            Self::Binding { error, .. } => error.code(),
            Self::Misuse(_) => "lua_script_error",
            Self::Memory => "lua_limit_exceeded",
        }
    }
}

impl std::fmt::Display for Cause {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied {
                operation,
                required_scope,
            } => write!(formatter, "{operation} requires {required_scope}"),
            Self::Binding { operation, error } => write!(formatter, "{operation}: {error}"),
            Self::Misuse(text) => formatter.write_str(text),
            Self::Memory => ScriptStop::MemoryLimit.fmt(formatter),
        }
    }
}

/// How a call from the script into the host ends when it does not succeed.
#[derive(Debug)]
pub(crate) enum Failed {
    /// Raised in the script, which can catch it.
    Raised(Cause),
    /// What a function of the script raised that the host had called, handed
    /// on as it is.
    Thrown(LuaValue),
    /// The script ends here; it cannot catch this.
    Stopped(ScriptStop),
    /// A fault of the Lua state or the engine.
    Host(LuaError),
}

impl Failed {
    pub(crate) fn misuse(text: impl Into<String>) -> Self {
        Self::Raised(Cause::Misuse(text.into()))
    }

    pub(crate) fn binding(operation: &'static str, error: CogniGraphError) -> Self {
        Self::Raised(Cause::Binding {
            operation,
            error: Box::new(error),
        })
    }

    /// An option of a binding that is not one, or has a value it cannot have.
    pub(crate) fn option(operation: &'static str, text: impl Into<String>) -> Self {
        Self::binding(operation, CogniGraphError::ValidationError(text.into()))
    }
}

impl From<Cause> for Failed {
    fn from(cause: Cause) -> Self {
        Self::Raised(cause)
    }
}

impl From<ScriptStop> for Failed {
    fn from(stop: ScriptStop) -> Self {
        match stop {
            // Like any refused allocation, it only ends what asked for it.
            ScriptStop::MemoryLimit => Self::Raised(Cause::Memory),
            stop => Self::Stopped(stop),
        }
    }
}

impl From<LuaError> for Failed {
    fn from(error: LuaError) -> Self {
        if is_memory_error(&error) {
            Self::Raised(Cause::Memory)
        } else if is_stack_overflow(&error) {
            Self::misuse(STACK_OVERFLOW)
        } else {
            Self::Host(error)
        }
    }
}

/// A refused allocation, however it was wrapped on its way.
pub(crate) fn is_memory_error(error: &LuaError) -> bool {
    matches!(innermost(error), LuaError::MemoryError(_))
}

/// What Lua says when recursion has used the stack of a coroutine.
const STACK_OVERFLOW: &str = "stack overflow";

/// Recursion of the script that met its end while the host worked on the Lua
/// stack: the same error of the script as anywhere else.
fn is_stack_overflow(error: &LuaError) -> bool {
    match innermost(error) {
        LuaError::StackError => true,
        // The position of the library function that met it can come first.
        LuaError::RuntimeError(text) => {
            let first = text.lines().next();
            first.is_some_and(|line| line.contains(STACK_OVERFLOW))
        }
        _ => false,
    }
}

/// The error that mlua's wrappers hold.
pub(crate) fn innermost(error: &LuaError) -> &LuaError {
    match error {
        LuaError::CallbackError { cause, .. } | LuaError::WithContext { cause, .. } => {
            innermost(cause)
        }
        other => other,
    }
}

/// A fault of the engine that a script met: no fault of the script.
#[derive(Debug)]
pub(crate) struct EngineFault(pub(crate) String);

impl std::fmt::Display for EngineFault {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for EngineFault {}

/// Whose fault a failed script is.
#[derive(Debug, Clone)]
pub enum ScriptFailure {
    /// A binding refused the caller, who does not hold the scope it needs.
    AccessDenied {
        operation: String,
        required_scope: String,
    },
    /// The host stopped the script.
    Stopped(ScriptStop),
    /// A binding failed; the error says whose fault it is.
    Binding {
        operation: String,
        error: Box<CogniGraphError>,
    },
    /// The script text does not parse.
    Syntax,
    /// The script raised an error, or called something in a way it refuses.
    Script,
    /// A fault of the engine, not of the script.
    Engine,
}

impl From<Cause> for ScriptFailure {
    fn from(cause: Cause) -> Self {
        match cause {
            Cause::Denied {
                operation,
                required_scope,
            } => Self::AccessDenied {
                operation: operation.into(),
                required_scope: required_scope.into(),
            },
            Cause::Binding { operation, error } => Self::Binding {
                operation: operation.into(),
                error,
            },
            Cause::Misuse(_) => Self::Script,
            Cause::Memory => Self::Stopped(ScriptStop::MemoryLimit),
        }
    }
}

/// The error that ended a script. It reads as its message.
#[derive(Debug, Clone)]
pub struct ScriptError {
    pub failure: ScriptFailure,
    pub message: String,
    /// The line of the script that failed, or that called what failed. There
    /// is none for a call in tail position (`return f()`), whose place Lua
    /// does not keep.
    pub line: Option<u32>,
    /// The functions of the script that were running, innermost first.
    pub traceback: Option<String>,
    /// The table that the script raised, as data.
    pub raised: Option<Box<serde_json::Value>>,
}

impl ScriptError {
    pub(crate) fn new(failure: ScriptFailure, message: impl Into<String>) -> Self {
        Self {
            failure,
            message: message.into(),
            line: None,
            traceback: None,
            raised: None,
        }
    }

    /// A fault met while the engine was set up or the script was started.
    pub(crate) fn engine(error: LuaError) -> Self {
        if is_memory_error(&error) {
            Self::from(ScriptStop::MemoryLimit)
        } else {
            Self::new(ScriptFailure::Engine, error.to_string())
        }
    }
}

impl From<ScriptStop> for ScriptError {
    fn from(stop: ScriptStop) -> Self {
        Self::new(ScriptFailure::Stopped(stop), stop.to_string())
    }
}

impl std::fmt::Display for ScriptError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ScriptError {}
