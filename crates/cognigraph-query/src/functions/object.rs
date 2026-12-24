//! `MERGE`, `UNSET` and `KEEP`: an object made out of others. They are mostly
//! given whole documents, so they take their arguments and copy nothing.

use serde_json::{Map, Value};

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
