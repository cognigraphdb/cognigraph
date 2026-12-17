//! `cognigraph import` sends a snapshot file in parts, so a snapshot larger
//! than the server's request limit can still be restored. Only individual
//! documents and the final control group can exceed the chosen part size.
//!
//! Both passes read a private copy of the input. The first pass checks that
//! the file is a complete snapshot, records each collection's settings
//! (`type`, `indexes`), measures the largest document of every other
//! collection and keeps the documents of the control (`_`) collections: an
//! Enterprise server validates the governance records they hold from the
//! request body, so they cannot arrive in pieces. Anything that cannot be
//! sent is refused there, before the first request. The second pass streams
//! every other document, application data and governed or generated records
//! alike, into requests that stay within the part size, repeating a
//! collection's settings in each request that carries its documents; the
//! control collections follow in one last request, which the server checks
//! against everything the earlier requests imported.
//!
//! Import is additive and overwrites documents with the same key, so the
//! parts rebuild what the whole snapshot builds. A missing reply does
//! not tell us whether the server applied that request.

#[path = "snapshot_keys.rs"]
mod keys;
#[path = "snapshot_stage.rs"]
mod staging;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{BufReader, Seek};
use std::path::Path;

use cognigraph_core::snapshot::imported_last;
use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, Visitor};
use serde_json::{Map, Value};

use crate::client::{RequestFailure, Stored};
use staging::{stage, temporary_failure};

/// The part size used when `--part-bytes` is not given.
pub const DEFAULT_PART_BYTES: usize = 64 * 1024 * 1024;
/// The smallest part size `--part-bytes` accepts.
pub const MIN_PART_BYTES: usize = 1024;

const ROOT_OPEN: &[u8] = br#"{"collections":{"#;
/// Closes the open collection (`documents`, then the entry) and the root.
const CLOSE_ALL: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub collections: usize,
    pub requests: usize,
}

/// Send the snapshot at `path` as import request bodies of at most `budget`
/// bytes except for a single larger document or the final control group.
/// No body exceeds `limit`. Pass the collection count with each body so the
/// caller can check the acknowledgement without parsing the body again.
pub fn send_in_parts(
    path: Option<&Path>,
    budget: usize,
    limit: usize,
    send: impl FnMut(Vec<u8>, usize) -> Result<(), RequestFailure>,
) -> Result<Summary, String> {
    let budget = budget.min(limit);
    let mut survey = Survey::default();
    let mut copy = stage(path)?;
    walk(&mut copy, &mut survey)?;
    survey.check_settings()?;
    let last = survey.last_body(limit)?;
    survey.check_sections(budget, limit)?;

    let mut parts = Parts {
        survey: &survey,
        budget,
        limit,
        send,
        body: ROOT_OPEN.to_vec(),
        open: None,
        sections: 0,
        docs_in_section: 0,
        had_documents: false,
        requests: 0,
        send_failed: false,
    };
    if let Err(error) = walk(&mut copy, &mut parts) {
        // A failed request already says how far the import got.
        return Err(match parts.requests {
            _ if parts.send_failed => error,
            0 => error,
            sent => {
                format!("{error}. Requests acknowledged: {sent}. Check the target before retrying.")
            }
        });
    }
    parts.finish()?;
    if let Some(body) = last {
        parts.send(body, survey.last.len())?;
    }
    Ok(Summary {
        collections: survey.seen.len(),
        requests: parts.requests,
    })
}

/// What the two passes do with the parts of the snapshot they meet.
trait Sink {
    fn begin(&mut self, name: &str) -> Result<(), String>;
    fn setting(&mut self, name: &str, field: String, value: Value);
    fn document(&mut self, name: &str, key: String, doc: Value) -> Result<(), String>;
    fn end(&mut self, name: &str) -> Result<(), String>;
}

/// First pass: settings, the largest document of each collection sent in
/// parts, and the documents of the control collections.
#[derive(Default)]
struct Survey {
    keys: keys::DocumentKeys,
    seen: BTreeSet<String>,
    settings: BTreeMap<String, Map<String, Value>>,
    largest: BTreeMap<String, (usize, String)>,
    last: BTreeMap<String, Map<String, Value>>,
}

impl Survey {
    /// The last request: every control collection, whole.
    fn last_body(&self, limit: usize) -> Result<Option<Vec<u8>>, String> {
        if self.last.is_empty() {
            return Ok(None);
        }
        let mut collections = Map::new();
        for (name, documents) in &self.last {
            let mut entry = self.settings.get(name).cloned().unwrap_or_default();
            entry.insert("documents".into(), Value::Object(documents.clone()));
            collections.insert(name.clone(), Value::Object(entry));
        }
        let body = serde_json::to_vec(&serde_json::json!({ "collections": collections }))
            .map_err(|e| e.to_string())?;
        if body.len() > limit {
            let names: Vec<&str> = self.last.keys().map(String::as_str).collect();
            return Err(format!(
                "the control collections ({}) must be imported together in one request; \
                 together they take {} bytes, over the server's limit of {limit} bytes. \
                 Nothing was imported.",
                names.join(", "),
                body.len()
            ));
        }
        Ok(Some(body))
    }

    /// Every entry's settings have the shape the server accepts, so a
    /// malformed entry is refused before any part is sent. The documents
    /// were already read as maps by the walk.
    fn check_settings(&self) -> Result<(), String> {
        for (name, settings) in &self.settings {
            cognigraph_core::snapshot::check_collection_entry(
                name,
                &Value::Object(settings.clone()),
            )
            .map_err(|error| format!("{error}. Nothing was imported."))?;
        }
        Ok(())
    }

    /// A single large document may travel alone up to the hard limit.
    /// An empty section has no such exception and cannot be split.
    fn check_sections(&self, budget: usize, limit: usize) -> Result<(), String> {
        for (name, settings) in &self.settings {
            if imported_last(name) {
                continue;
            }
            let overhead = ROOT_OPEN.len() + header(name, Some(settings)).len() + CLOSE_ALL;
            let Some((size, key)) = self.largest.get(name) else {
                if overhead > budget {
                    let reason = if overhead > limit {
                        format!("over the server's limit of {limit} bytes")
                    } else {
                        format!("increase --part-bytes to at least {overhead}")
                    };
                    return Err(format!(
                        "empty collection `{name}` needs {overhead} bytes in one request: {reason}. Nothing was imported."
                    ));
                }
                continue;
            };
            let alone = overhead + size;
            if alone > limit {
                return Err(format!(
                    "document {name}/{key} takes {alone} bytes as an import request, over the \
                     server's limit of {limit} bytes, so it cannot be imported. Nothing was \
                     imported."
                ));
            }
        }
        Ok(())
    }
}

impl Sink for Survey {
    fn begin(&mut self, name: &str) -> Result<(), String> {
        if !self.seen.insert(name.to_string()) {
            return Err(format!("collection `{name}` appears twice in the snapshot"));
        }
        self.settings.entry(name.to_string()).or_default();
        if imported_last(name) {
            self.last.entry(name.to_string()).or_default();
        }
        Ok(())
    }

    fn setting(&mut self, name: &str, field: String, value: Value) {
        self.settings
            .entry(name.to_string())
            .or_default()
            .insert(field, value);
    }

    fn document(&mut self, name: &str, key: String, doc: Value) -> Result<(), String> {
        cognigraph_core::snapshot::check_document(name, &key, &doc).map_err(|e| e.to_string())?;
        if let Some(documents) = self.last.get_mut(name) {
            if documents.insert(key, doc).is_some() {
                return Err(keys::duplicate(name));
            }
            return Ok(());
        }
        self.keys.insert(name, &key)?;
        let size = entry(&key, &doc)?.len();
        let largest = self.largest.entry(name.to_string()).or_default();
        if size > largest.0 {
            *largest = (size, key);
        }
        Ok(())
    }

    fn end(&mut self, name: &str) -> Result<(), String> {
        std::mem::take(&mut self.keys).finish(name)
    }
}

/// Second pass: every document outside the control collections, streamed
/// into request bodies.
struct Parts<'a, F> {
    survey: &'a Survey,
    budget: usize,
    limit: usize,
    send: F,
    body: Vec<u8>,
    /// The collection whose section is open at the end of `body`.
    open: Option<String>,
    sections: usize,
    docs_in_section: usize,
    had_documents: bool,
    requests: usize,
    /// A failed send already reports the number of earlier acknowledgements.
    send_failed: bool,
}

impl<F: FnMut(Vec<u8>, usize) -> Result<(), RequestFailure>> Parts<'_, F> {
    /// Add `name`'s section if it is not open, then the document entry if
    /// any, starting a new request first when the body would pass the budget.
    fn add(&mut self, name: &str, entry: Option<&[u8]>) -> Result<(), String> {
        let header = header(name, self.survey.settings.get(name));
        let projected = |parts: &Self| {
            let same = parts.open.as_deref() == Some(name);
            let opening = if same {
                0
            } else {
                header.len() + if parts.open.is_some() { 3 } else { 0 }
            };
            let entry = entry.map_or(0, |e| {
                e.len() + usize::from(same && parts.docs_in_section > 0)
            });
            parts.body.len() + opening + entry + CLOSE_ALL
        };
        if projected(self) > self.budget && self.sections > 0 {
            self.flush()?;
        }
        if self.open.as_deref() != Some(name) {
            if self.open.is_some() {
                self.body.extend_from_slice(b"}},");
            }
            self.body.extend_from_slice(&header);
            self.open = Some(name.to_string());
            self.sections += 1;
            self.docs_in_section = 0;
        }
        if let Some(entry) = entry {
            if self.docs_in_section > 0 {
                self.body.push(b',');
            }
            self.body.extend_from_slice(entry);
            self.docs_in_section += 1;
        }
        if self.body.len() + CLOSE_ALL > self.limit {
            return Err(format!(
                "an import request for `{name}` would exceed the server's limit of {} bytes",
                self.limit
            ));
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), String> {
        let mut body = std::mem::replace(&mut self.body, ROOT_OPEN.to_vec());
        if self.open.take().is_some() {
            body.extend_from_slice(b"}}");
        }
        body.extend_from_slice(b"}}");
        let sections = std::mem::take(&mut self.sections);
        self.docs_in_section = 0;
        self.send(body, sections)
    }

    fn finish(&mut self) -> Result<(), String> {
        if self.sections > 0 {
            self.flush()?;
        }
        Ok(())
    }

    fn send(&mut self, body: Vec<u8>, collections: usize) -> Result<(), String> {
        if let Err(RequestFailure { message, stored }) = (self.send)(body, collections) {
            self.send_failed = true;
            let acknowledged = self.requests;
            let outcome = match stored {
                Stored::Nothing => "This request was not applied.",
                Stored::NothingInCommunity => {
                    "A Community server did not apply this request. An Enterprise server may \
                     have stored it and then refused the result."
                }
                Stored::Unknown => "Its outcome is unknown.",
            };
            let next = match (stored, acknowledged) {
                (Stored::Nothing, 0) => "Nothing was imported.",
                (Stored::Nothing, _) => "Check the target before retrying.",
                _ => "Check the target and wait for any active import to finish before retrying.",
            };
            return Err(format!(
                "import stopped at request {}: {message}. {outcome} \
                 Requests acknowledged: {acknowledged}. {next}",
                acknowledged + 1,
            ));
        }
        self.requests += 1;
        Ok(())
    }
}

impl<F: FnMut(Vec<u8>, usize) -> Result<(), RequestFailure>> Sink for Parts<'_, F> {
    fn begin(&mut self, _name: &str) -> Result<(), String> {
        self.had_documents = false;
        Ok(())
    }

    fn setting(&mut self, _name: &str, _field: String, _value: Value) {}

    fn document(&mut self, name: &str, key: String, doc: Value) -> Result<(), String> {
        if imported_last(name) {
            return Ok(());
        }
        self.had_documents = true;
        self.add(name, Some(&entry(&key, &doc)?))
    }

    fn end(&mut self, name: &str) -> Result<(), String> {
        if imported_last(name) || self.had_documents {
            return Ok(());
        }
        // An empty collection is still created by the import.
        self.add(name, None)
    }
}

/// `"name":{<settings>,"documents":{`
fn header(name: &str, settings: Option<&Map<String, Value>>) -> Vec<u8> {
    let mut out = json_bytes(name);
    out.extend_from_slice(b":{");
    for (field, value) in settings.into_iter().flatten() {
        out.extend_from_slice(&json_bytes(field));
        out.push(b':');
        out.extend_from_slice(&serde_json::to_vec(value).unwrap_or_default());
        out.push(b',');
    }
    out.extend_from_slice(br#""documents":{"#);
    out
}

/// `"key":<document>`
fn entry(key: &str, doc: &Value) -> Result<Vec<u8>, String> {
    let mut out = json_bytes(key);
    out.push(b':');
    serde_json::to_writer(&mut out, doc).map_err(|e| e.to_string())?;
    Ok(out)
}

fn json_bytes(text: &str) -> Vec<u8> {
    serde_json::to_vec(text).unwrap_or_default()
}

fn walk<S: Sink>(file: &mut File, sink: &mut S) -> Result<(), String> {
    file.rewind()
        .map_err(|e| format!("rewind staged snapshot: {e}"))?;
    walk_reader(BufReader::new(file), sink, |error| {
        format!("the file is not a complete snapshot ({error})")
    })
}

fn walk_reader<S: Sink>(
    reader: impl std::io::Read,
    sink: &mut S,
    describe: impl FnOnce(serde_json::Error) -> String,
) -> Result<(), String> {
    let mut walk = Walk {
        sink,
        failure: None,
    };
    let mut reader = serde_json::Deserializer::from_reader(reader);
    let parsed = Root(&mut walk)
        .deserialize(&mut reader)
        .and_then(|()| reader.end());
    match (parsed, walk.failure) {
        (_, Some(failure)) => Err(failure),
        (Err(error), None) => Err(describe(error)),
        (Ok(()), None) => Ok(()),
    }
}

/// Read a whole snapshot from `reader`, one document at a time, and check
/// that it is complete, with the same rules as an import: names given once
/// and valid collection settings and document identities.
/// Returns the number of collections.
pub fn check_snapshot(reader: impl std::io::Read) -> Result<usize, String> {
    let mut names = Names::default();
    walk_reader(reader, &mut names, |error| {
        format!("the server response is not a complete snapshot ({error})")
    })?;
    Ok(names.seen.len())
}

/// A sink that checks collection names and each entry's settings, holding
/// only the settings of the entry being read.
#[derive(Default)]
struct Names {
    keys: keys::DocumentKeys,
    seen: BTreeSet<String>,
    settings: Map<String, Value>,
}

impl Sink for Names {
    fn begin(&mut self, name: &str) -> Result<(), String> {
        if !self.seen.insert(name.to_string()) {
            return Err(format!("collection `{name}` appears twice in the snapshot"));
        }
        Ok(())
    }
    fn setting(&mut self, _: &str, field: String, value: Value) {
        self.settings.insert(field, value);
    }
    fn document(&mut self, name: &str, key: String, doc: Value) -> Result<(), String> {
        cognigraph_core::snapshot::check_document(name, &key, &doc)
            .map_err(|e| format!("invalid snapshot in the server response: {e}"))?;
        self.keys.insert(name, &key)
    }
    /// The settings may follow the documents, so the entry is checked once
    /// it is closed, with the import's own rule.
    fn end(&mut self, name: &str) -> Result<(), String> {
        std::mem::take(&mut self.keys).finish(name)?;
        let settings = Value::Object(std::mem::take(&mut self.settings));
        cognigraph_core::snapshot::check_collection_entry(name, &settings).map_err(|error| {
            format!("the server response is not a snapshot the import accepts: {error}")
        })
    }
}

struct Walk<'a, S> {
    sink: &'a mut S,
    failure: Option<String>,
}

impl<S: Sink> Walk<'_, S> {
    fn check<E: de::Error>(&mut self, result: Result<(), String>) -> Result<(), E> {
        result.map_err(|failure| {
            self.failure = Some(failure);
            E::custom("stopped")
        })
    }
}

struct Root<'w, 'a, S>(&'w mut Walk<'a, S>);
struct Collections<'w, 'a, S>(&'w mut Walk<'a, S>);
struct Collection<'w, 'a, S>(&'w mut Walk<'a, S>, &'w str);
struct Documents<'w, 'a, S>(&'w mut Walk<'a, S>, &'w str);

impl<'de, S: Sink> DeserializeSeed<'de> for Root<'_, '_, S> {
    type Value = ();
    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de, S: Sink> Visitor<'de> for Root<'_, '_, S> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a snapshot object with a `collections` object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut found = false;
        while let Some(field) = map.next_key::<String>()? {
            if field != "collections" {
                map.next_value::<IgnoredAny>()?;
            } else if found {
                return Err(de::Error::custom("`collections` appears twice"));
            } else {
                found = true;
                map.next_value_seed(Collections(&mut *self.0))?;
            }
        }
        if !found {
            return Err(de::Error::custom(
                "the snapshot has no `collections` object",
            ));
        }
        Ok(())
    }
}

impl<'de, S: Sink> DeserializeSeed<'de> for Collections<'_, '_, S> {
    type Value = ();
    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de, S: Sink> Visitor<'de> for Collections<'_, '_, S> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a `collections` object keyed by collection name")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(name) = map.next_key::<String>()? {
            let begun = self.0.sink.begin(&name);
            self.0.check(begun)?;
            map.next_value_seed(Collection(&mut *self.0, &name))?;
            let ended = self.0.sink.end(&name);
            self.0.check(ended)?;
        }
        Ok(())
    }
}

impl<'de, S: Sink> DeserializeSeed<'de> for Collection<'_, '_, S> {
    type Value = ();
    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de, S: Sink> Visitor<'de> for Collection<'_, '_, S> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "collection `{}` as an object", self.1)
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let name = self.1;
        let mut documents = false;
        while let Some(field) = map.next_key::<String>()? {
            if field != "documents" {
                let value: Value = map.next_value()?;
                self.0.sink.setting(name, field, value);
            } else if documents {
                return Err(de::Error::custom(format!(
                    "`documents` appears twice in collection `{name}`"
                )));
            } else {
                documents = true;
                map.next_value_seed(Documents(&mut *self.0, name))?;
            }
        }
        Ok(())
    }
}

impl<'de, S: Sink> DeserializeSeed<'de> for Documents<'_, '_, S> {
    type Value = ();
    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de, S: Sink> Visitor<'de> for Documents<'_, '_, S> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "the documents of `{}` as an object keyed by _key",
            self.1
        )
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            let doc: Value = map.next_value()?;
            let added = self.0.sink.document(self.1, key, doc);
            self.0.check(added)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "snapshot_parts_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "snapshot_parts_entry_tests.rs"]
mod entry_tests;
