//! Regular-expression functions.
//!
//! Patterns are compiled once and cached: a FILTER over a 27k-row collection
//! calls the same function once per row, and recompiling the identical pattern
//! each time is pure waste. The cache is bounded — an unbounded map keyed by
//! user input is a memory-growth vector.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};

/// Plenty for real queries, where the pattern set is fixed by the query text.
const CACHE_CAPACITY: usize = 256;

/// Patterns by case flag. Shared rather than cloned: a cloned `Regex`
/// starts with an empty search cache, which every row would then rebuild.
type Patterns = [HashMap<String, Arc<Regex>>; 2];

fn compiled(pattern: &str, case_insensitive: bool) -> Option<Arc<Regex>> {
    static CACHE: OnceLock<Mutex<Patterns>> = OnceLock::new();
    let cache = CACHE.get_or_init(Mutex::default);
    let slot = usize::from(case_insensitive);
    // A poisoned lock must not take the query down: fall back to compiling.
    if let Ok(guard) = cache.lock()
        && let Some(found) = guard[slot].get(pattern)
    {
        return Some(found.clone());
    }
    let built = Arc::new(
        RegexBuilder::new(pattern)
            .case_insensitive(case_insensitive)
            .size_limit(1 << 20)
            .build()
            .ok()?,
    );
    if let Ok(mut guard) = cache.lock() {
        if guard[0].len() + guard[1].len() >= CACHE_CAPACITY {
            guard.iter_mut().for_each(HashMap::clear);
        }
        guard[slot].insert(pattern.to_string(), built.clone());
    }
    Some(built)
}

fn case_insensitive(args: &[Value], index: usize) -> bool {
    args.get(index).and_then(Value::as_bool).unwrap_or(false)
}

/// `REGEX_TEST(text, pattern [, case_insensitive])` → bool.
/// A non-string argument or an uncompilable pattern is null, never false —
/// "did not match" and "could not ask" are different answers.
pub(super) fn fn_regex_test(args: &[Value]) -> Value {
    let (Some(text), Some(pattern)) = (args[0].as_str(), args[1].as_str()) else {
        return Value::Null;
    };
    match compiled(pattern, case_insensitive(args, 2)) {
        Some(re) => json!(re.is_match(text)),
        None => Value::Null,
    }
}

/// `REGEX_REPLACE(text, pattern, replacement [, case_insensitive])` → string.
/// Replaces every match; `$1`/`${name}` in the replacement refer to groups.
pub(super) fn fn_regex_replace(args: &[Value]) -> Value {
    regex_replace_bounded(args, u64::MAX).unwrap_or(Value::Null)
}

/// `REGEX_REPLACE` with an output ceiling: `None` when the result would pass
/// `limit` bytes. A replacement can multiply a text (every match becomes the
/// replacement), so the executor passes what is left of the query's memory
/// budget and stops before the oversized string exists.
pub(crate) fn regex_replace_bounded(args: &[Value], limit: u64) -> Option<Value> {
    let (Some(text), Some(pattern), Some(replacement)) =
        (args[0].as_str(), args[1].as_str(), args[2].as_str())
    else {
        return Some(Value::Null);
    };
    let Some(re) = compiled(pattern, case_insensitive(args, 3)) else {
        return Some(Value::Null);
    };
    // The same walk `Regex::replace_all` performs, with a size check per match.
    let mut out = String::new();
    let mut last = 0;
    for captures in re.captures_iter(text) {
        let Some(whole) = captures.get(0) else {
            continue;
        };
        out.push_str(&text[last..whole.start()]);
        captures.expand(replacement, &mut out);
        last = whole.end();
        if out.len() as u64 > limit {
            return None;
        }
    }
    out.push_str(&text[last..]);
    if out.len() as u64 > limit {
        return None;
    }
    Some(json!(out))
}

#[cfg(test)]
#[path = "regex_tests.rs"]
mod regex_tests;
