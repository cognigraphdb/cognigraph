//! The HTTP meaning of a failed Lua script.
//!
//! The match has no catch-all on purpose: a new kind of script failure does
//! not compile until someone decides whose fault it is. A failure the
//! caller's script caused answers 4xx with a stable `code`; only a fault of
//! the engine or the store answers 500.

use cognigraph_core::{CogniGraphError, ScriptErrorKind};
use cognigraph_lua::{ScriptFailure, ScriptStop};
use cognigraph_query::{ExecutionBudget, ExecutionError};

use crate::cgql_errors::cgql_error;

/// The scope Lua's write bindings and writing queries require.
const DOCUMENTS_WRITE: &str = "documents:write";

/// Map a script failure to the error the caller should see. `message` is the
/// engine's text for it; `budget` is the CGQL budget the script ran under;
/// `authentication_disabled` is true when the request carries no user, which
/// keeps Lua read-only.
pub(super) fn script_error(
    failure: ScriptFailure,
    message: String,
    authentication_disabled: bool,
    budget: &ExecutionBudget,
) -> CogniGraphError {
    // With authentication off nobody can hold a scope, so naming one would
    // not help; say what the mode is instead.
    let refused_write = |operation: &str| {
        CogniGraphError::Forbidden(if authentication_disabled {
            format!("{operation} is refused: Lua is read-only when authentication is disabled")
        } else {
            format!("{operation} requires {DOCUMENTS_WRITE}")
        })
    };
    let in_operation = |operation: String, error: CogniGraphError| CogniGraphError::InOperation {
        operation,
        source: Box::new(error),
    };
    match failure {
        ScriptFailure::AccessDenied {
            operation,
            required_scope,
        } if required_scope == DOCUMENTS_WRITE => refused_write(&operation),
        ScriptFailure::AccessDenied {
            operation,
            required_scope,
        } => CogniGraphError::Forbidden(format!("{operation} requires {required_scope}")),
        ScriptFailure::ForbiddenBackend => CogniGraphError::Forbidden(message),
        ScriptFailure::Unavailable => CogniGraphError::ConnectionError(message),
        // The request was dropped, so nobody reads this answer.
        ScriptFailure::Stopped(ScriptStop::Cancelled) => CogniGraphError::LuaError(message),
        ScriptFailure::Stopped(
            stop
            @ (ScriptStop::InstructionLimit | ScriptStop::TimeBudget | ScriptStop::MemoryLimit),
        ) => CogniGraphError::ScriptError {
            kind: ScriptErrorKind::Limit,
            message: stop.to_string(),
        },
        ScriptFailure::Query {
            operation,
            error: ExecutionError::MutationNotAllowed,
        } => refused_write(&operation),
        // Answered as the CGQL routes answer the same error.
        ScriptFailure::Query { operation, error } => {
            in_operation(operation, cgql_error(error, budget).0)
        }
        // Answered as the store's error is answered on its own route; a
        // store fault stays a 500.
        ScriptFailure::Binding { operation, error } => in_operation(operation, error),
        ScriptFailure::Syntax => CogniGraphError::ScriptError {
            kind: ScriptErrorKind::Syntax,
            message,
        },
        ScriptFailure::Script => CogniGraphError::ScriptError {
            kind: ScriptErrorKind::Runtime,
            message,
        },
        ScriptFailure::Engine => CogniGraphError::LuaError(message),
    }
}
