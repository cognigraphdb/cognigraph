//! Every neuron a filtered list names, read page by page.

use serde_json::Value;

/// Rows asked for per request: the server's largest list page.
pub const PAGE: usize = 1_000;

/// Reads `/neurons?...` (`path` holds the filter) with `get` until the
/// server reports no further page.
pub fn all_neurons(
    path: &str,
    mut get: impl FnMut(&str) -> Result<Value, String>,
) -> Result<Vec<Value>, String> {
    let mut neurons = Vec::new();
    loop {
        let response = get(&format!("{path}&limit={PAGE}&offset={}", neurons.len()))?;
        let Some(page) = response["neurons"].as_array() else {
            return Err(format!(
                "the server answered without a `neurons` list: {response}"
            ));
        };
        let more = response["has_more"] == Value::Bool(true);
        if more && page.is_empty() {
            return Err("the server reported more neurons but sent no neurons".into());
        }
        neurons.extend(page.iter().cloned());
        if !more {
            return Ok(neurons);
        }
    }
}

#[cfg(test)]
#[path = "neuron_pages_tests.rs"]
mod tests;
