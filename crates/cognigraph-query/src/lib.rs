//! CogniGraph Query Language parser, planner, and executor.
//!
//! This crate owns the storage-agnostic CGQL pipeline: parsing, validation,
//! planning, in-memory execution, and execution through `GraphBackend`.

pub mod ast;
mod comparison;
pub mod executor;
pub mod functions;
mod parser;
pub mod planner;
mod search_options;
mod spelling;
mod traversal_options;
pub mod validation;

pub use ast::*;
pub use executor::{
    Allow, Cancellation, Control, DEFAULT_MAX_INTERMEDIATE_ROWS, DEFAULT_MAX_MEMORY_BYTES,
    ExecutionBudget, QueryMode, parse_and_execute_backend_controlled,
    parse_and_execute_backend_with_mode, parse_and_execute_backend_with_options,
};
pub use executor::{
    ExecutionError, InMemoryDataset, MAX_VALUE_DEPTH, execute_plan, own_weight, parse_and_execute,
    value_weight,
};
pub use executor::{execute_backend_plan, parse_and_execute_backend};
pub use parser::{
    MAX_EXPRESSION_DEPTH, MAX_EXPRESSION_NESTING, MAX_QUERY_BYTES, ParseError, parse_query,
};
pub use planner::{LogicalPlan, PlanError, PlanSource, parse_and_plan, plan_query};
pub use validation::{
    ValidationError, ValidationOptions, validate_query, validate_query_with_options,
};
