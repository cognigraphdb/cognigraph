//! Every neuron a filtered list names, read page by page.

use serde_json::Value;

/// Rows asked for per request: the server's largest list page.
pub const PAGE: usize = 1_000;

/// Reads `/neurons?...` (`path` holds the filter) with `get` until the
/// server reports no further page.
pub fn all_neurons(
    path: &str,
    get: impl FnMut(&str) -> Result<Value, String>,
) -> Result<Vec<Value>, String> {
    let mut neurons = Vec::new();
    read_pages(path, get, |page| neurons.extend(page))?;
    Ok(neurons)
}

/// Server pages are in key order. The oldest proposal can be on any page.
pub fn pending_neurons(
    path: &str,
    limit: Option<u64>,
    get: impl FnMut(&str) -> Result<Value, String>,
) -> Result<Vec<Value>, String> {
    let keep = limit
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(usize::MAX);
    let mut pending = Vec::new();
    read_pages(path, get, |page| {
        pending.extend(page);
        // Keep only the best prefix between pages, even for a long queue.
        if pending.len() > keep {
            pending.select_nth_unstable_by(keep, oldest_first);
            pending.truncate(keep);
        }
    })?;
    pending.sort_unstable_by(oldest_first);
    Ok(pending)
}

fn oldest_first(left: &Value, right: &Value) -> std::cmp::Ordering {
    let time = |row: &Value| row["proposed_at"].as_u64().unwrap_or(0);
    time(left)
        .cmp(&time(right))
        .then_with(|| left["_key"].as_str().cmp(&right["_key"].as_str()))
}

fn read_pages(
    path: &str,
    mut get: impl FnMut(&str) -> Result<Value, String>,
    mut visit: impl FnMut(Vec<Value>),
) -> Result<(), String> {
    let mut offset = 0;
    loop {
        let mut response = get(&format!("{path}&limit={PAGE}&offset={offset}"))?;
        let more = response["has_more"] == Value::Bool(true);
        let Some(page) = response.get_mut("neurons").and_then(Value::as_array_mut) else {
            return Err(format!(
                "the server answered without a `neurons` list: {response}"
            ));
        };
        if more && page.is_empty() {
            return Err("the server reported more neurons but sent no neurons".into());
        }
        offset += page.len();
        visit(std::mem::take(page));
        if !more {
            return Ok(());
        }
    }
}

#[cfg(test)]
#[path = "neuron_pages_tests.rs"]
mod tests;
