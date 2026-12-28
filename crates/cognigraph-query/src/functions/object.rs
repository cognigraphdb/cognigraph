//! `MERGE`, `UNSET` and `KEEP`: an object made out of others. `ATTRIBUTES` and
//! `VALUES`: the lists an object is made of, and `ZIP` back. They are mostly given
//! whole documents, so they take their arguments and copy nothing.

use serde_json::{Map, Value};

use super::value::flag;

/// `MERGE(object, …)`: the fields of every object, the last value of each.
/// Only the fields themselves are merged, so an object inside one is replaced
/// whole, and a null is a value like any other. One argument may be the list
/// of the objects. Anything that is not an object → null.
pub(super) fn fn_merge(mut args: Vec<Value>) -> Value {
    if let [Value::Array(objects)] = args.as_mut_slice() {
        args = std::mem::take(objects);
    }
    let mut merged = Map::new();
    for object in args {
        match object {
            Value::Object(fields) if merged.is_empty() => merged = fields,
            Value::Object(fields) => merged.extend(fields),
            _ => return Value::Null,
        }
    }
    Value::Object(merged)
}

/// `UNSET(object, name, …)`: the object without the named fields.
pub(super) fn fn_unset(mut args: Vec<Value>) -> Value {
    let Some((mut fields, names)) = fields_and_names(&mut args) else {
        return Value::Null;
    };
    for name in names {
        fields.remove(name);
    }
    Value::Object(fields)
}

/// `KEEP(object, name, …)`: the object with only the named fields.
pub(super) fn fn_keep(mut args: Vec<Value>) -> Value {
    let Some((mut fields, names)) = fields_and_names(&mut args) else {
        return Value::Null;
    };
    Value::Object(
        names
            .into_iter()
            .filter_map(|name| fields.remove_entry(name))
            .collect(),
    )
}

/// The fields `ATTRIBUTES` and `VALUES` list, sorted by name as an object keeps
/// them; without the store's own, which start with an underscore, if so asked.
fn listed(args: &mut [Value]) -> Option<impl Iterator<Item = (String, Value)> + use<>> {
    let without_own = flag(args, 1)?;
    let Value::Object(fields) = std::mem::take(&mut args[0]) else {
        return None;
    };
    Some(
        fields
            .into_iter()
            .filter(move |(name, _)| !(without_own && name.starts_with('_'))),
    )
}

/// `ATTRIBUTES(object [, without_own [, sorted]])`: the names of the fields. They
/// are sorted in any case; AQL has the last argument, so it is accepted.
pub(super) fn fn_attributes(mut args: Vec<Value>) -> Value {
    match (flag(&args, 2), listed(&mut args)) {
        (Some(_), Some(fields)) => fields.map(|(name, _)| Value::String(name)).collect(),
        _ => Value::Null,
    }
}

/// `VALUES(object [, without_own])`: the values, in the order of their names.
pub(super) fn fn_values(mut args: Vec<Value>) -> Value {
    match listed(&mut args) {
        Some(fields) => fields.map(|(_, value)| value).collect(),
        None => Value::Null,
    }
}

/// `ZIP(names, values)`: the object with these fields, the last value of a name
/// that comes twice. Two lists of one length, the first of texts, or null.
pub(super) fn fn_zip(mut args: Vec<Value>) -> Value {
    let (Some(Value::Array(values)), Some(Value::Array(names))) = (args.pop(), args.pop()) else {
        return Value::Null;
    };
    if names.len() != values.len() {
        return Value::Null;
    }
    let mut fields = Map::new();
    for (name, value) in names.into_iter().zip(values) {
        let Value::String(name) = name else {
            return Value::Null;
        };
        fields.insert(name, value);
    }
    Value::Object(fields)
}

/// The fields of the first argument, and the names the others give one by
/// one, in lists, or both. Nothing when the first is not an object or a name
/// is not text: a missing name must not pass for "nothing to remove".
fn fields_and_names(args: &mut [Value]) -> Option<(Map<String, Value>, Vec<&str>)> {
    let (Value::Object(fields), given) = args.split_first_mut()? else {
        return None;
    };
    let mut names = Vec::with_capacity(given.len());
    for arg in given {
        match arg {
            Value::Array(items) => {
                for item in items {
                    names.push(item.as_str()?);
                }
            }
            _ => names.push(arg.as_str()?),
        }
    }
    Some((std::mem::take(fields), names))
}
