//! How many rows one typed binding call may return.
//!
//! A binding that lists rows takes its count from the script. The count is
//! read strictly and capped as the HTTP routes cap it, and it may not pass
//! the script's row budget, the one each CGQL query it runs receives.

use cognigraph_core::CogniGraphError;
use mlua::Value as LuaValue;

use crate::LuaExecutionControl;

/// Largest number of rows one binding call returns: the cap of the HTTP
/// search and relationships routes.
pub(crate) const MAX_BINDING_ROWS: usize = 1_000;

/// The `limit` a script passed: nothing, or a whole number from 1 to
/// [`MAX_BINDING_ROWS`]. Anything else is refused, never replaced by the
/// default.
pub(crate) fn requested(value: LuaValue) -> Result<Option<usize>, CogniGraphError> {
    let Some(count) = whole_number("limit", value)? else {
        return Ok(None);
    };
    if count < 1.0 {
        return Err(invalid(format!("`limit` must be at least 1, not {count}")));
    }
    if count > MAX_BINDING_ROWS as f64 {
        return Err(invalid(format!(
            "`limit` is {count}; the maximum is {MAX_BINDING_ROWS}"
        )));
    }
    Ok(Some(count as usize))
}

/// The `offset` a script passed: nothing, or a whole number from 0.
pub(crate) fn offset(value: LuaValue) -> Result<Option<usize>, CogniGraphError> {
    match whole_number("offset", value)? {
        None => Ok(None),
        Some(count) if count < 0.0 => {
            Err(invalid(format!("`offset` must be at least 0, not {count}")))
        }
        Some(count) => Ok(Some(count.min(usize::MAX as f64) as usize)),
    }
}

/// The rows to ask the store for: the requested count, or the binding's
/// default lowered to the row budget. A call that would read past the row
/// budget, its offset included, is refused.
pub(crate) fn rows(
    control: &LuaExecutionControl,
    requested: Option<usize>,
    offset: usize,
    default: usize,
) -> Result<usize, CogniGraphError> {
    let budget = control.row_budget();
    let limit = requested.unwrap_or_else(|| match budget {
        Some(rows) => default.min(usize::try_from(rows).unwrap_or(usize::MAX)),
        None => default,
    });
    if let Some(rows) = budget {
        let read = (limit as u64).saturating_add(offset as u64);
        if read > rows {
            let what = if offset == 0 {
                format!("`limit` is {limit}")
            } else {
                format!("`offset` plus `limit` is {read}")
            };
            return Err(invalid(format!(
                "{what}; the script's row budget ({rows} rows) allows no more"
            )));
        }
    }
    Ok(limit)
}

/// The page size for `graph.neighbors` when the script names no `limit`:
/// the cap, lowered to the row budget.
pub(crate) fn all_edges_cap(control: &LuaExecutionControl) -> usize {
    match control.row_budget() {
        Some(rows) => MAX_BINDING_ROWS.min(usize::try_from(rows).unwrap_or(usize::MAX)),
        None => MAX_BINDING_ROWS,
    }
}

/// Refuse to return part of a vertex's edges as if it were all of them.
pub(crate) fn too_many_edges(control: &LuaExecutionControl, cap: usize) -> CogniGraphError {
    let reason = match control.row_budget() {
        Some(rows) if (rows as usize) == cap => {
            format!(", the script's row budget ({rows} rows)")
        }
        _ => String::new(),
    };
    invalid(format!(
        "the vertex has more than {cap} edges{reason}; pass a `limit` of at most {cap} to read the first page"
    ))
}

pub(crate) fn whole_number(name: &str, value: LuaValue) -> Result<Option<f64>, CogniGraphError> {
    let number = match value {
        LuaValue::Nil => return Ok(None),
        LuaValue::Integer(number) => number as f64,
        LuaValue::Number(number) => number,
        other => {
            return Err(invalid(format!(
                "`{name}` must be a whole number, not {}",
                crate::place::a_type(&other)
            )));
        }
    };
    if !number.is_finite() || number.fract() != 0.0 {
        return Err(invalid(format!(
            "`{name}` must be a whole number, not {number}"
        )));
    }
    Ok(Some(number))
}

fn invalid(message: String) -> CogniGraphError {
    CogniGraphError::ValidationError(message)
}
