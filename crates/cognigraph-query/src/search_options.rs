//! The `OPTIONS { … }` of a `VECTOR_SEARCH` or `TEXT_SEARCH` source: what it
//! may hold, and its values.
//!
//! An option says what is searched and how much of it is read, before any
//! row is there. So `k` and `model` are constants, and `filter` holds only
//! what a backend can decide for a document by itself.

use std::collections::HashMap;

use cognigraph_core::FieldPredicate;
use serde_json::Value;

use crate::ast::{Expr, ObjectField};
use crate::comparison::{PushPredicate, PushValue, push_conjuncts, push_value, resolve_predicates};
use crate::executor::ExecutionError;
use crate::validation::ValidationError;

pub(crate) const VECTOR_SEARCH: &str = "VECTOR_SEARCH";
pub(crate) const TEXT_SEARCH: &str = "TEXT_SEARCH";

/// The largest `k`: the largest count LIMIT takes.
const MAX_K: u64 = 10_000;

/// The options of one search as the query wrote them, names and literals
/// checked. A bind variable is checked when its value is there.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SearchOptions {
    search: &'static str,
    pub k: Option<PushValue>,
    pub model: Option<PushValue>,
    pub filter: Vec<PushPredicate>,
}

/// The options of `search`, the source of the variable `var`.
pub(crate) fn read(
    search: &'static str,
    var: &str,
    options: &[ObjectField],
) -> Result<SearchOptions, ValidationError> {
    let mut read = SearchOptions {
        search,
        k: None,
        model: None,
        filter: Vec::new(),
    };
    for (index, ObjectField { name, value }) in options.iter().enumerate() {
        if options[..index].iter().any(|one| one.name == *name) {
            return Err(ValidationError::DuplicateObjectField(name.clone()));
        }
        match name.as_str() {
            "k" => read.k = Some(constant(value).ok_or_else(|| wrong_k(search))?),
            "model" if search == VECTOR_SEARCH => {
                read.model = Some(constant(value).ok_or_else(|| wrong_model(search))?);
            }
            "filter" if search == VECTOR_SEARCH => read.filter = comparisons(value, var)?,
            _ => {
                return Err(ValidationError::UnknownSearchOption {
                    search,
                    name: name.clone(),
                });
            }
        }
    }
    if let Some(PushValue::Literal(k)) = &read.k {
        whole_number(search, k)?;
    }
    if let Some(PushValue::Literal(model)) = &read.model {
        text(search, model)?;
    }
    Ok(read)
}

impl SearchOptions {
    /// How many hits to read, when the query says so.
    pub fn k(&self, bind_vars: &HashMap<String, Value>) -> Result<Option<usize>, ExecutionError> {
        self.value(&self.k, bind_vars, whole_number)
    }

    pub fn model(
        &self,
        bind_vars: &HashMap<String, Value>,
    ) -> Result<Option<String>, ExecutionError> {
        self.value(&self.model, bind_vars, text)
    }

    pub fn filter(
        &self,
        bind_vars: &HashMap<String, Value>,
    ) -> Result<Vec<FieldPredicate>, ExecutionError> {
        resolve_predicates(&self.filter, bind_vars).map_err(ExecutionError::BindVariableNotFound)
    }

    fn value<T>(
        &self,
        option: &Option<PushValue>,
        bind_vars: &HashMap<String, Value>,
        checked: impl Fn(&'static str, &Value) -> Result<T, ValidationError>,
    ) -> Result<Option<T>, ExecutionError> {
        let Some(option) = option else {
            return Ok(None);
        };
        let value = option
            .resolve(bind_vars)
            .map_err(ExecutionError::BindVariableNotFound)?;
        let checked = checked(self.search, &value).map_err(crate::executor::validation)?;
        Ok(Some(checked))
    }
}

/// A literal or a bind variable; no option takes a list.
fn constant(expr: &Expr) -> Option<PushValue> {
    push_value(expr).filter(|value| !matches!(value, PushValue::List(_)))
}

/// The comparisons of a `filter`, all of which the backend decides.
fn comparisons(filter: &Expr, var: &str) -> Result<Vec<PushPredicate>, ValidationError> {
    let mut comparisons = Vec::new();
    if !push_conjuncts(filter, var, &mut comparisons) {
        return Err(ValidationError::InvalidSearchFilter(var.to_string()));
    }
    if comparisons.iter().any(|one| one.path[0] == "_score") {
        return Err(ValidationError::SearchFilterOnScore(var.to_string()));
    }
    Ok(comparisons)
}

fn whole_number(search: &'static str, value: &Value) -> Result<usize, ValidationError> {
    value
        .as_u64()
        .filter(|k| (1..=MAX_K).contains(k))
        .and_then(|k| usize::try_from(k).ok())
        .ok_or_else(|| wrong_k(search))
}

fn text(search: &'static str, value: &Value) -> Result<String, ValidationError> {
    value
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| wrong_model(search))
}

fn wrong_k(search: &'static str) -> ValidationError {
    ValidationError::InvalidSearchOption {
        search,
        name: "k",
        takes: format!("a whole number from 1 to {MAX_K}"),
    }
}

fn wrong_model(search: &'static str) -> ValidationError {
    ValidationError::InvalidSearchOption {
        search,
        name: "model",
        takes: "a string".into(),
    }
}
