//! Canonical.

use super::*;

pub fn canonical_digest<T: Serialize>(value: &T) -> Result<String, CogniGraphError> {
    canonical_value_digest(serde_json::to_value(value)?)
}
/// The digest of the canonical form of a JSON tree the caller gives up: it
/// is normalised in place and hashed as it is written, so no second tree
/// and no byte copy of it are held.
pub(crate) fn canonical_value_digest(value: Value) -> Result<String, CogniGraphError> {
    #[cfg(test)]
    CANONICAL_PASSES.with(|n| n.set(n.get() + 1));
    let canonical = canonicalize(value)?;
    let mut hasher = HashingWriter(Sha256::new());
    serde_json::to_writer(&mut hasher, &canonical)?;
    Ok(prefixed_hex(&hasher.0.finalize()))
}
pub(crate) fn canonical_json_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, CogniGraphError> {
    #[cfg(test)]
    CANONICAL_PASSES.with(|n| n.set(n.get() + 1));
    let canonical = canonicalize(serde_json::to_value(value)?)?;
    serde_json::to_vec(&canonical).map_err(CogniGraphError::from)
}
/// Feeds written bytes to a SHA-256 state.
struct HashingWriter(Sha256);
impl std::io::Write for HashingWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
#[cfg(test)]
thread_local! {
    /// Canonical passes made by this module on the current thread.
    pub(crate) static CANONICAL_PASSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub fn digest_bytes(bytes: &[u8]) -> String {
    prefixed_hex(&Sha256::digest(bytes))
}
fn prefixed_hex(digest: &[u8]) -> String {
    let hex = digest
        .iter()
        .fold(String::with_capacity(64), |mut output, byte| {
            use std::fmt::Write;
            let _ = write!(output, "{byte:02x}");
            output
        });
    format!("sha256:{hex}")
}
/// Normalise a JSON tree in place: text and keys to NFC, keys in order.
/// The input is consumed as the output is built, so the two never coexist.
pub(super) fn canonicalize(value: Value) -> Result<Value, CogniGraphError> {
    match value {
        Value::Object(map) => {
            let mut output = serde_json::Map::new();
            for (key, value) in map {
                if output.insert(nfc(key), canonicalize(value)?).is_some() {
                    return Err(validation(
                        "canonical JSON contains object keys that collide after NFC normalization",
                    ));
                }
            }
            Ok(Value::Object(output))
        }
        Value::Array(values) => values
            .into_iter()
            .map(canonicalize)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::String(text) => Ok(Value::String(nfc(text))),
        other => Ok(other),
    }
}
/// Text in NFC; text already in NFC is kept as it is, without a copy.
fn nfc(text: String) -> String {
    if unicode_normalization::is_nfc(&text) {
        text
    } else {
        text.nfc().collect()
    }
}

#[cfg(test)]
#[path = "canonical_memory_tests.rs"]
mod memory_tests;
