//! Why a script failed, as a typed cause a host can answer for.
//!
//! mlua wraps an error raised in a Rust callback as `CallbackError`, and a
//! script can catch and re-raise it. The markers below travel inside that
//! chain and are found again with `downcast_ref`, which walks it; their text
//! is what the script's error message has always said.

use cognigraph_core::CogniGraphError;
use cognigraph_query::ExecutionError;

/// Why the host stopped a script before it finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptStop {
    InstructionLimit,
    TimeBudget,
    /// The script's Lua state reached its memory ceiling.
    MemoryLimit,
    /// The request that ran the script was dropped.
    Cancelled,
}

impl std::fmt::Display for ScriptStop {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InstructionLimit => "Script exceeded instruction limit",
            Self::TimeBudget => "Script exceeded time budget",
            Self::MemoryLimit => "Script exceeded memory limit",
            Self::Cancelled => "Script execution cancelled",
        })
    }
}

impl std::error::Error for ScriptStop {}

/// A store error a graph binding raised, kept whole.
#[derive(Debug)]
pub(crate) struct BindingFailure {
    operation: String,
    error: CogniGraphError,
}

impl BindingFailure {
    pub(crate) fn new(operation: &str, error: CogniGraphError) -> Self {
        Self {
            operation: operation.into(),
            error,
        }
    }
}

impl std::fmt::Display for BindingFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.operation, self.error)
    }
}

impl std::error::Error for BindingFailure {}

/// A CGQL execution error `graph.query` raised, kept whole.
#[derive(Debug)]
pub(crate) struct QueryFailure {
    operation: String,
    error: ExecutionError,
}

impl QueryFailure {
    pub(crate) fn new(operation: &str, error: ExecutionError) -> Self {
        Self {
            operation: operation.into(),
            error,
        }
    }
}

impl std::fmt::Display for QueryFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.operation, self.error)
    }
}

impl std::error::Error for QueryFailure {}

/// A value of the script that has no JSON form, or not the one a binding
/// needs; the text names its place.
#[derive(Debug)]
pub(crate) struct ValueRefused(pub(crate) String);

impl std::fmt::Display for ValueRefused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ValueRefused {}

/// The cause of a failed `LuaEngine::execute`.
#[derive(Debug)]
pub enum ScriptFailure {
    /// A binding refused the caller: a write without `documents:write`, or
    /// a query on a backend without parsed CGQL.
    AccessDenied {
        operation: String,
        required_scope: String,
    },
    /// The store refused protected data below a binding.
    ForbiddenBackend,
    /// The store could not be reached.
    Unavailable,
    /// The host stopped the script.
    Stopped(ScriptStop),
    /// `graph.query` failed; the error says whose fault it is.
    Query {
        operation: String,
        error: ExecutionError,
    },
    /// A binding's store call failed; the error says whose fault it is.
    Binding {
        operation: String,
        error: CogniGraphError,
    },
    /// The script text does not parse.
    Syntax,
    /// The script raised an error, or called something in a way it refuses.
    Script,
    /// Anything else: a fault of the engine, not of the script.
    Engine,
}

impl ScriptFailure {
    /// Classify an error `LuaEngine::execute` returned. A typed cause found
    /// anywhere in the error's chain wins over how mlua wrapped it.
    pub fn of(error: &mlua::Error) -> Self {
        if let Some(denied) = error.downcast_ref::<crate::WriteAccessDenied>() {
            return Self::AccessDenied {
                operation: denied.operation.clone(),
                required_scope: denied.required_scope.clone(),
            };
        }
        if crate::is_forbidden_backend_access(error) {
            return Self::ForbiddenBackend;
        }
        if crate::is_backend_unavailable(error) {
            return Self::Unavailable;
        }
        if let Some(stop) = error.downcast_ref::<ScriptStop>() {
            return Self::Stopped(*stop);
        }
        if let Some(failure) = error.downcast_ref::<QueryFailure>() {
            return Self::Query {
                operation: failure.operation.clone(),
                error: failure.error.clone(),
            };
        }
        if let Some(failure) = error.downcast_ref::<BindingFailure>() {
            return Self::Binding {
                operation: failure.operation.clone(),
                error: failure.error.clone(),
            };
        }
        // Also what the script returned, which no callback wraps.
        if error.downcast_ref::<ValueRefused>().is_some() {
            return Self::Script;
        }
        match error {
            mlua::Error::SyntaxError { .. } => Self::Syntax,
            // Raised by the script, or by a callback it called, which also
            // carries a bad argument. `execute` returns no other script error
            // at the top level.
            mlua::Error::RuntimeError(_) | mlua::Error::CallbackError { .. } => Self::Script,
            _ => Self::Engine,
        }
    }
}
