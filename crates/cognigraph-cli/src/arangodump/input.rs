//! JSON decoding shared by metadata, structures and records.

use serde_json::Value;

/// serde_json reads an integer literal beyond i64::MIN..=u64::MAX as the
/// nearest double. Accept that only when the token names the double without
/// changing a written value: its exact value, its shortest spelling or the
/// dumper's spelling. Check the original tokens, including overwritten
/// fields, before their spelling disappears. Leave JSON syntax, decimal and
/// exponent parsing and the container limit to serde_json.
pub(super) fn parse(bytes: &[u8]) -> Option<Value> {
    let mut quoted = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if quoted => i += 1,
            b'"' => quoted = !quoted,
            b'-' | b'0'..=b'9' if !quoted => {
                let start = i;
                let mut float = false;
                while let Some(byte) = bytes.get(i) {
                    match byte {
                        b'.' | b'e' | b'E' => float = true,
                        b'+' | b'-' | b'0'..=b'9' => {}
                        _ => break,
                    }
                    i += 1;
                }
                // Both endpoints are 20 bytes, including the minus sign.
                if !float && i - start >= 20 {
                    let token = &bytes[start..i];
                    let bound: &[u8] = if token[0] == b'-' {
                        b"-9223372036854775808"
                    } else {
                        b"18446744073709551615"
                    };
                    if (token.len() > bound.len() || token > bound)
                        && !std::str::from_utf8(token).is_ok_and(super::doubles::names_double)
                    {
                        return None;
                    }
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    serde_json::from_slice(bytes).ok()
}
