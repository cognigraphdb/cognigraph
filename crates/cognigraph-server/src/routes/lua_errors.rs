//! The HTTP meaning of a failed Lua script.
//!
//! The match has no catch-all on purpose: a new kind of script failure does
//! not compile until someone decides whose fault it is. A failure the
//! caller's script caused answers 4xx with a stable `code`; only a fault of
//! the engine or the store answers 500.

use cognigraph_core::{CogniGraphError, ScriptErrorKind};
use cognigraph_lua::{ScriptError, ScriptFailure, ScriptStop};

/// The scope Lua's write bindings and writing queries require.
const DOCUMENTS_WRITE: &str = "documents:write";

/// Map a script failure to the error the caller should see, with the place in
/// the script. `authentication_disabled` is true when the request carries no
/// user, which keeps Lua read-only.
pub(super) fn script_error(failed: ScriptError, authentication_disabled: bool) -> CogniGraphError {
    let ScriptError {
        failure,
        message,
        line,
        traceback,
        raised,
    } = failed;
    let script = |kind, message| CogniGraphError::ScriptError { kind, message };
    let source = match failure {
        // With authentication off nobody can hold a scope, so naming one would
        // not help; say what the mode is instead.
        ScriptFailure::AccessDenied {
            operation,
            required_scope,
        } if required_scope == DOCUMENTS_WRITE && authentication_disabled => {
            CogniGraphError::Forbidden(format!(
                "{operation} is refused: Lua is read-only when authentication is disabled"
            ))
        }
        ScriptFailure::AccessDenied {
            operation,
            required_scope,
        } => CogniGraphError::Forbidden(format!("{operation} requires {required_scope}")),
        // The request was dropped, so nobody reads this answer.
        ScriptFailure::Stopped(ScriptStop::Cancelled) => CogniGraphError::LuaError(message),
        ScriptFailure::Stopped(
            ScriptStop::InstructionLimit
            | ScriptStop::TimeBudget
            | ScriptStop::MemoryLimit
            | ScriptStop::CallDepth,
        ) => script(ScriptErrorKind::Limit, message),
        // Answered as the same error is answered on its own route; a store
        // fault stays a 500.
        ScriptFailure::Binding { operation, error } => CogniGraphError::InOperation {
            operation,
            source: error,
        },
        ScriptFailure::Syntax => script(ScriptErrorKind::Syntax, message),
        ScriptFailure::Script => script(ScriptErrorKind::Runtime, message),
        ScriptFailure::Engine => CogniGraphError::LuaError(message),
    };
    CogniGraphError::InScript {
        source: Box::new(source),
        line,
        traceback,
        raised,
    }
}
