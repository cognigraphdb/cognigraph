//! CGQL built-in function registry.
//!
//! Function *names* and *arity* are checked at validation time; argument
//! *types* are lenient at execution time — a wrong type yields `null`
//! (document-store semantics, consistent with null-falsy filters).

mod aggregate;
mod date;
mod list;
mod numeric;
mod object;
mod regex;
mod statistics;
mod string;
mod table;
mod value;

pub(crate) use aggregate::{AGGREGATES, Kept, Running, aggregate_name};
pub(crate) use cognigraph_core::value_order as total_order;
pub(crate) use numeric::{exact_integer, integer_value};
pub(crate) use value::{Distinct, write_canonical};

use serde_json::Value;

pub use table::FUNCTIONS;

pub struct FunctionDef {
    pub name: &'static str,
    pub min_args: usize,
    /// `None` = variadic.
    pub max_args: Option<usize>,
    eval: Eval,
}

/// What a function does with its arguments.
enum Eval {
    Reads(fn(&[Value]) -> Value),
    /// Makes its result out of them.
    Takes(fn(Vec<Value>) -> Value),
    /// Its result can be far larger than its arguments. It is told how many
    /// bytes the result may take, and stops with nothing before it passes them.
    Bounded(fn(&[Value], u64) -> Option<Value>),
}

impl FunctionDef {
    /// Whether it can be called with so many arguments.
    pub fn takes(&self, count: usize) -> bool {
        count >= self.min_args && self.max_args.is_none_or(|max| count <= max)
    }

    /// Its result, or `None` for one that would be larger than `limit` bytes
    /// where the arguments do not already set its size.
    pub fn call_within(&self, args: Vec<Value>, limit: u64) -> Option<Value> {
        if !self.takes(args.len()) {
            return Some(Value::Null);
        }
        match self.eval {
            Eval::Reads(eval) => Some(eval(&args)),
            Eval::Takes(eval) => Some(eval(args)),
            Eval::Bounded(eval) => eval(&args, limit),
        }
    }

    pub fn arity_description(&self) -> String {
        match (self.min_args, self.max_args) {
            (min, Some(max)) if min == max => format!("{min}"),
            (min, Some(max)) => format!("{min}..{max}"),
            (min, None) => format!("{min}+"),
        }
    }
}

/// Look up a function by case-insensitive name.
pub fn lookup(name: &str) -> Option<&'static FunctionDef> {
    FUNCTIONS
        .iter()
        .find(|def| def.name.eq_ignore_ascii_case(name))
}
