//! Request paths built from identifiers. Every path segment and query value
//! is percent-encoded byte by byte, keeping only the unreserved characters
//! (`A-Z a-z 0-9 - . _ ~`), so a key containing `?`, `#`, `%`, `/` or a
//! space reaches the resource it names. A segment the URL rules would drop or
//! merge (`.`, `..`) or an empty one is refused: no encoding survives URL
//! normalization for those, and sending them would address another resource.

/// `/seg/seg?name=value&...` with every part encoded; an error names a
/// segment that cannot be sent.
pub fn api_path(segments: &[&str], query: &[(&str, String)]) -> Result<String, String> {
    let mut path = String::new();
    for segment in segments {
        if matches!(*segment, "" | "." | "..") {
            return Err(format!(
                "{segment:?} cannot be sent as a path segment: URLs drop or merge it, so the \
                 request would reach another resource"
            ));
        }
        path.push('/');
        encode_into(&mut path, segment);
    }
    for (index, (name, value)) in query.iter().enumerate() {
        path.push(if index == 0 { '?' } else { '&' });
        encode_into(&mut path, name);
        path.push('=');
        encode_into(&mut path, value);
    }
    Ok(path)
}

fn encode_into(out: &mut String, text: &str) {
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
}
