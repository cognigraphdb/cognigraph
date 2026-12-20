use super::*;
use flate2::Compression;
use flate2::write::{DeflateEncoder, GzEncoder};
use std::io::Write;

fn gzip(data: &[u8], level: u32) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::new(level));
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

/// Read through `Members` with reads of `step` bytes until the end or an
/// error, returning what was handed on and the error, if any.
fn drain(bytes: &[u8], step: usize) -> (Vec<u8>, Option<io::Error>) {
    let temp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(temp.path(), bytes).unwrap();
    let mut members = Members::open(temp.path()).unwrap();
    let mut out = Vec::new();
    let mut buffer = vec![0; step];
    loop {
        match members.read(&mut buffer) {
            Ok(0) => return (out, None),
            Ok(read) => out.extend_from_slice(&buffer[..read]),
            Err(error) => return (out, Some(error)),
        }
    }
}

#[test]
fn members_end_at_input_buffer_boundaries() {
    // Stored blocks add five bytes each; the header is ten. Put the end of
    // the deflate data, then the trailer, on the 32 KiB input boundary.
    for size in [INPUT_BUFFER - 15, INPUT_BUFFER - 15 - 8] {
        let first = vec![b'a'; size];
        let mut bytes = gzip(&first, 0);
        bytes.extend(gzip(b"second\n", 6));
        let (out, error) = drain(&bytes, 4096);
        assert!(error.is_none(), "{size}: {error:?}");
        assert_eq!(out, [&first[..], b"second\n"].concat());
    }
}

#[test]
fn damage_hands_on_what_precedes_it_for_any_read_size() {
    let data = format!("{{\"x\":1}}\n{}\n{{\"y\":2}}\n", " ".repeat(70_000));
    for level in [0, 1, 6, 9] {
        let mut raw = DeflateEncoder::new(Vec::new(), Compression::new(level));
        raw.write_all(data.as_bytes()).unwrap();
        raw.flush().unwrap();
        let mut bytes = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
        bytes.extend(raw.get_ref());
        bytes.push(7); // A reserved block type.
        for step in [1, 7, 8192, 1 << 20] {
            let (out, error) = drain(&bytes, step);
            assert_eq!(out, data.as_bytes(), "level {level}, reads of {step}");
            let error = error.expect("damage is reported");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }
}

#[test]
fn padding_and_truncation_are_refused_after_the_output() {
    // A lone zero is an unfinished header; before a member, an invalid one.
    let mut padded = gzip(b"row\n", 6);
    padded.push(0);
    let (out, error) = drain(&padded, 64);
    assert_eq!(
        (out.as_slice(), error.unwrap().kind()),
        (&b"row\n"[..], io::ErrorKind::UnexpectedEof)
    );
    padded.extend(gzip(b"next\n", 6));
    let (out, error) = drain(&padded, 64);
    assert_eq!(
        (out.as_slice(), error.unwrap().kind()),
        (&b"row\n"[..], io::ErrorKind::InvalidData)
    );
    let whole = gzip(b"row\n", 6);
    let (out, error) = drain(&whole[..whole.len() - 3], 64);
    assert_eq!(
        (out.as_slice(), error.unwrap().kind()),
        (&b"row\n"[..], io::ErrorKind::UnexpectedEof)
    );
    let (out, error) = drain(&[], 64);
    assert_eq!(
        (out.len(), error.unwrap().kind()),
        (0, io::ErrorKind::UnexpectedEof)
    );
}
