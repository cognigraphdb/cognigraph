//! What an execution error means outside the query language.
//!
//! Whoever answers for a query (the HTTP routes, a Lua script) sees the same
//! error for the same cause. The match has no catch-all on purpose: a new
//! `ExecutionError` variant does not compile until someone decides whose
//! fault it is.

use cognigraph_core::CogniGraphError;

use super::{ExecutionBudget, ExecutionError};

impl ExecutionError {
    /// The error for the caller of the query. `budget` is the budget the query
    /// ran under; it supplies the time limit, which this error does not carry.
    pub fn into_error(self, budget: &ExecutionBudget) -> CogniGraphError {
        use ExecutionError as E;
        let message = self.to_string();
        let exceeded = |name: &str, limit: u64, unit: &str, message: String| {
            CogniGraphError::QueryBudgetExceeded {
                budget: name.into(),
                limit,
                unit: unit.into(),
                message,
            }
        };
        match self {
            // The query text or its bind variables are wrong.
            E::Plan(_)
            | E::BindVariableNotFound(_)
            | E::MissingBindVariables(_)
            | E::UnexpectedBindVariables(_)
            | E::IdentifierNotFound(_)
            | E::UnsupportedFunction(_)
            | E::InvalidInput(_)
            // A value the query computed has the wrong type.
            | E::ExpectedNumber
            | E::ExpectedBool
            | E::ExpectedVector
            | E::ExpectedArraySource
            | E::TraversalStartNotId(_)
            | E::TraversalTargetNotId(_)
            // The caller named the wrong document.
            | E::InvalidDocumentKey
            | E::MutationKeyOutsideCollection { .. } => CogniGraphError::ValidationError(message),

            // The request that asked was dropped, so nobody reads this answer.
            E::Cancelled => CogniGraphError::QueryError(message),

            // The query names a collection or a document that does not exist.
            E::CollectionNotFound(collection) => CogniGraphError::CollectionNotFound(collection),
            E::DocumentNotFound { collection, key } => {
                CogniGraphError::DocumentNotFound { collection, key }
            }

            // A mutation where only reads are allowed, or data the caller may
            // not read.
            E::MutationNotAllowed => CogniGraphError::Forbidden(message),
            E::Forbidden(detail) => CogniGraphError::Forbidden(detail),

            E::Conflict(detail) => CogniGraphError::DocumentConflict(detail),
            E::UniqueViolation {
                collection,
                index,
                existing,
            } => CogniGraphError::UniqueViolation {
                collection,
                index,
                existing,
            },

            // The query is valid and was stopped at a limit.
            E::RowBudgetExceeded(limit) => exceeded("source_rows", limit, "rows", message),
            E::IntermediateRowBudgetExceeded(limit) => {
                exceeded("intermediate_rows", limit, "rows", message)
            }
            E::MemoryBudgetExceeded(limit) => exceeded("memory", limit, "bytes", message),
            E::TimeBudgetExceeded => {
                let limit = budget.time_budget_ms.unwrap_or_default();
                exceeded("time", limit, "ms", format!("{message} ({limit} ms)"))
            }

            E::Connection(detail) => CogniGraphError::ConnectionError(detail),

            // Not the caller's doing.
            E::Backend(_) | E::MutationUnsupported => CogniGraphError::QueryError(message),
        }
    }
}
