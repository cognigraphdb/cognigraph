//! The HTTP meaning of a CGQL execution error: that of the error it stands
//! for ([`ExecutionError::into_error`]). Both query routes answer through this
//! one function.

use cognigraph_query::{ExecutionBudget, ExecutionError};

use crate::error::AppError;

/// Map an execution error to the response the caller should see. `budget` is
/// the budget the query ran under.
pub(crate) fn cgql_error(error: ExecutionError, budget: &ExecutionBudget) -> AppError {
    AppError(error.into_error(budget))
}

#[cfg(test)]
#[path = "cgql_errors_tests.rs"]
mod tests;
