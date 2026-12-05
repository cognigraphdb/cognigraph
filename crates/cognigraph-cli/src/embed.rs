//! `embed COLLECTION FILE`: send a JSONL file of pre-chunked documents to
//! the server's embed route in requests bounded in bytes and in items.
//!
//! The file is read twice, a line at a time. The first pass checks every
//! line, so a malformed file sends nothing. The second pass sends. Each
//! request is stored atomically by the server. A file is stored request by
//! request, and a failure reports the lines already stored and the line to
//! resume from.

use std::fs::File;
use std::io::{BufRead, BufReader};

use serde_json::{Value, json};

use crate::client::Api;

/// The embed route's body limit: axum's default, which the documents router
/// keeps.
pub const ROUTE_BODY_LIMIT: usize = 2 * 1024 * 1024;
pub const MIN_REQUEST_BYTES: usize = 1024;
pub const DEFAULT_REQUEST_BYTES: usize = 1024 * 1024;
pub const DEFAULT_REQUEST_ITEMS: usize = 1_000;
pub const MAX_REQUEST_ITEMS: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub collection: String,
    pub file: String,
    pub text_field: Option<String>,
    pub batch_size: Option<u64>,
    /// Largest request body; `None` is [`DEFAULT_REQUEST_BYTES`].
    pub request_bytes: Option<usize>,
    /// Most items per request; `None` is [`DEFAULT_REQUEST_ITEMS`].
    pub request_items: Option<usize>,
    /// First line of the file to send (1-based); `None` is the first.
    pub start_line: Option<u64>,
}

/// `embed COLLECTION FILE [flags]`, each flag at most once.
pub fn parse(collection: &str, file: &str, tail: &[&str]) -> Result<Options, String> {
    let mut options = Options {
        collection: collection.to_string(),
        file: file.to_string(),
        text_field: None,
        batch_size: None,
        request_bytes: None,
        request_items: None,
        start_line: None,
    };
    let mut rest = tail;
    while let Some((flag, after)) = rest.split_first() {
        let Some((value, after)) = after.split_first() else {
            return Err(format!("{flag} requires a value"));
        };
        rest = after;
        let twice = || format!("{flag} is given twice");
        match *flag {
            "--text-field" => {
                if options.text_field.replace(value.to_string()).is_some() {
                    return Err(twice());
                }
            }
            "--batch-size" => {
                let size = value
                    .parse()
                    .map_err(|_| format!("--batch-size expects a number, got `{value}`"))?;
                if options.batch_size.replace(size).is_some() {
                    return Err(twice());
                }
            }
            "--request-bytes" => {
                let bytes = in_range(flag, value, MIN_REQUEST_BYTES, ROUTE_BODY_LIMIT, "bytes")?;
                if options.request_bytes.replace(bytes).is_some() {
                    return Err(twice());
                }
            }
            "--request-items" => {
                let items = in_range(flag, value, 1, MAX_REQUEST_ITEMS, "items")?;
                if options.request_items.replace(items).is_some() {
                    return Err(twice());
                }
            }
            "--start-line" => {
                let line = in_range(flag, value, 1, usize::MAX, "a line number")?;
                if options.start_line.replace(line as u64).is_some() {
                    return Err(twice());
                }
            }
            other => return Err(format!("unknown flag `{other}`")),
        }
    }
    Ok(options)
}

fn in_range(flag: &str, value: &str, min: usize, max: usize, unit: &str) -> Result<usize, String> {
    match value.parse::<usize>() {
        Ok(number) if (min..=max).contains(&number) => Ok(number),
        _ if max == usize::MAX => Err(format!(
            "{flag} must be {unit} of at least {min}, not `{value}`"
        )),
        _ => Err(format!(
            "{flag} must be a whole number of {unit} from {min} to {max}, not `{value}`"
        )),
    }
}

pub fn run(api: &Api, options: &Options) -> Result<Value, String> {
    let bound = options.request_bytes.unwrap_or(DEFAULT_REQUEST_BYTES);
    let max_items = options.request_items.unwrap_or(DEFAULT_REQUEST_ITEMS);
    let empty = body(options, Vec::new());
    let envelope = serde_json::to_vec(&empty).map_err(|e| e.to_string())?.len();

    for_each_item(options, |line, _, size| {
        if envelope + size > bound {
            return Err(format!(
                "{} line {line}: the item is {size} bytes, and a request of at most {bound} bytes \
                 (--request-bytes) cannot carry it; nothing was sent",
                options.file
            ));
        }
        Ok(())
    })?;

    let mut pending = Pending::default();
    let mut sent = Sent::default();
    for_each_item(options, |line, item, size| {
        if !pending.items.is_empty()
            && (pending.items.len() == max_items || pending.bytes + 1 + size > bound)
        {
            send(api, options, &mut pending, &mut sent)?;
        }
        pending.bytes = if pending.items.is_empty() {
            envelope + size
        } else {
            pending.bytes + 1 + size
        };
        pending.first_line.get_or_insert(line);
        pending.last_line = line;
        pending.items.push(item);
        Ok(())
    })?;
    if !pending.items.is_empty() {
        send(api, options, &mut pending, &mut sent)?;
    }
    Ok(json!({
        "stored": sent.stored,
        "requests": sent.requests,
        "first_line": sent.first_line,
        "last_line": sent.last_line,
        "keys": sent.keys,
        "model": sent.model,
        "batches": sent.batches,
    }))
}

fn body(options: &Options, items: Vec<Value>) -> Value {
    let mut body = json!({ "collection": options.collection, "items": items });
    if let Some(field) = &options.text_field {
        body["text_field"] = json!(field);
    }
    if let Some(size) = options.batch_size {
        body["batch_size"] = json!(size);
    }
    body
}

/// Call `visit` with the physical line number, the object and its
/// serialized size for every non-blank line from the start line on.
fn for_each_item(
    options: &Options,
    mut visit: impl FnMut(u64, Value, usize) -> Result<(), String>,
) -> Result<(), String> {
    let start = options.start_line.unwrap_or(1);
    let file = File::open(&options.file).map_err(|e| format!("read {}: {e}", options.file))?;
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let number = index as u64 + 1;
        let line = line.map_err(|e| format!("read {} line {number}: {e}", options.file))?;
        if number < start || line.trim().is_empty() {
            continue;
        }
        let item: Value = serde_json::from_str(&line)
            .map_err(|e| format!("{} line {number}: {e}; nothing was sent", options.file))?;
        if !item.is_object() {
            return Err(format!(
                "{} line {number}: expected a JSON object; nothing was sent",
                options.file
            ));
        }
        let size = serde_json::to_vec(&item).map_err(|e| e.to_string())?.len();
        visit(number, item, size)?;
    }
    Ok(())
}

#[derive(Default)]
struct Pending {
    items: Vec<Value>,
    bytes: usize,
    first_line: Option<u64>,
    last_line: u64,
}

#[derive(Default)]
struct Sent {
    stored: u64,
    requests: u64,
    first_line: Option<u64>,
    last_line: Option<u64>,
    keys: Vec<Value>,
    model: Option<Value>,
    batches: u64,
}

fn send(
    api: &Api,
    options: &Options,
    pending: &mut Pending,
    sent: &mut Sent,
) -> Result<(), String> {
    let first = pending.first_line.take().unwrap_or_default();
    let last = pending.last_line;
    let items = std::mem::take(&mut pending.items);
    let number = sent.requests + 1;
    let response = api
        .post("/documents/embed", &body(options, items))
        .map_err(|error| {
            let stored = match (sent.first_line, sent.last_line) {
                (Some(from), Some(to)) => {
                    format!("lines {from}-{to} are stored ({} items)", sent.stored)
                }
                _ => "nothing is stored".to_string(),
            };
            format!(
                "request {number} (lines {first}-{last}) failed: {error}; {stored}; \
             rerun with --start-line {first} to continue"
            )
        })?;
    sent.requests = number;
    sent.stored += response["stored"].as_u64().unwrap_or_default();
    sent.batches += response["batches"].as_u64().unwrap_or_default();
    if let Some(keys) = response["keys"].as_array() {
        sent.keys.extend(keys.iter().cloned());
    }
    sent.model = response.get("model").cloned();
    sent.first_line.get_or_insert(first);
    sent.last_line = Some(last);
    Ok(())
}
