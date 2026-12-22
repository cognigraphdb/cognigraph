//! Gzip cases shared with the reference reader: padding, adjacent members,
//! trailer order, header fields and damaged deflate data.
use super::import;
use flate2::Crc;
use serde_json::Value;
use std::fs;

const STEM: &str = "items_11111111111111111111111111111111";

fn bytes(items: &Value) -> Vec<u8> {
    let mut data = Vec::new();
    for item in items.as_array().unwrap() {
        match item.as_u64() {
            Some(spaces) => data.resize(data.len() + spaces as usize, b' '),
            None => data.extend_from_slice(item.as_str().unwrap().as_bytes()),
        }
    }
    data
}

fn field(value: &Value) -> Vec<u8> {
    let mut text = match value.as_u64() {
        Some(count) => vec![b'x'; count as usize],
        None => value.as_str().unwrap().as_bytes().to_vec(),
    };
    text.push(0);
    text
}

/// Stored deflate blocks of at most 65,535 bytes; the last one is final if asked.
fn stored(data: &[u8], last: bool) -> Vec<u8> {
    let mut blocks = Vec::new();
    let mut pieces = data.chunks(65_535).peekable();
    if pieces.peek().is_none() {
        blocks.extend_from_slice(&[u8::from(last), 0, 0, 0xff, 0xff]);
    }
    while let Some(piece) = pieces.next() {
        let length = piece.len() as u16;
        blocks.push(u8::from(last && pieces.peek().is_none()));
        blocks.extend_from_slice(&length.to_le_bytes());
        blocks.extend_from_slice(&(!length).to_le_bytes());
        blocks.extend_from_slice(piece);
    }
    blocks
}

fn header(options: &Value) -> Vec<u8> {
    let has = |name| !options[name].is_null();
    let flags = [("hcrc", 2), ("extra", 4), ("name", 8), ("comment", 16)]
        .into_iter()
        .filter(|&(name, _)| has(name))
        .fold(0u8, |flags, (_, bit)| flags | bit);
    let mut head = vec![0x1f, 0x8b, 8, flags, 0, 0, 0, 0, 0, 0xff];
    if let Some(extra) = options["extra"].as_str() {
        let extra: Vec<u8> = (0..extra.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&extra[i..i + 2], 16).unwrap())
            .collect();
        head.extend_from_slice(&(extra.len() as u16).to_le_bytes());
        head.extend_from_slice(&extra);
    }
    for name in ["name", "comment"] {
        if has(name) {
            head.extend(field(&options[name]));
        }
    }
    if has("hcrc") {
        let mut crc = Crc::new();
        crc.update(&head);
        let sum = (crc.sum() & 0xffff) as u16 ^ u16::from(options["hcrc"] == "bad");
        head.extend_from_slice(&sum.to_le_bytes());
    }
    head
}

fn part(item: &Value) -> Vec<u8> {
    if let Some(hex) = item["hex"].as_str() {
        return (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
    }
    if !item["stored"].is_null() {
        return stored(&bytes(&item["stored"]), false);
    }
    if item["member"].is_null() {
        return header(&item["header"]);
    }
    let data = bytes(&item["member"]);
    let mut crc = Crc::new();
    crc.update(&data);
    let mut trailer = [crc.sum().to_le_bytes(), crc.amount().to_le_bytes()].concat();
    match item["trailer"].as_str() {
        Some("crc") => trailer[0] ^= 1,
        Some("size") => trailer[4] ^= 1,
        _ => {}
    }
    let mut member = header(&item["header"]);
    member.extend(stored(&data, true));
    member.extend(trailer);
    member.truncate(member.len() - item["truncate"].as_u64().unwrap_or(0) as usize);
    member
}

#[test]
fn shared_gzip_cases() {
    let shared: Value = serde_json::from_str(include_str!("../dump_gzip.json")).unwrap();
    for case in shared["cases"].as_array().unwrap() {
        let temp = tempfile::tempdir().unwrap();
        let dump = temp.path().join("dump");
        fs::create_dir(&dump).unwrap();
        fs::write(dump.join("dump.json"), "{}").unwrap();
        fs::write(
            dump.join(format!("{STEM}.structure.json")),
            shared["structure"].to_string(),
        )
        .unwrap();
        let data: Vec<u8> = case["parts"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(part)
            .collect();
        fs::write(dump.join(format!("{STEM}.data.json.gz")), data).unwrap();
        let dest = temp.path().join("store.redb");
        let error = case["error"].as_str();
        for args in [&["--dry-run"][..], &[]] {
            let out = import(&dump, &dest, args);
            let report: Value = serde_json::from_slice(&out.stdout).unwrap();
            let name = &case["case"];
            assert_eq!(
                out.status.code(),
                Some(if error.is_some() { 3 } else { 0 }),
                "{name}: {report}"
            );
            assert_eq!(dest.exists(), error.is_none() && args.is_empty(), "{name}");
            assert_eq!(
                report["errors"][0]["code"].as_str(),
                error,
                "{name}: {report}"
            );
            assert_eq!(
                report["errors"][0]["line"], case["line"],
                "{name}: {report}"
            );
            assert_eq!(
                report["dropped"]["_rev"], case["dropped"],
                "{name}: {report}"
            );
            if let Some(keys) = case["keys"].as_array() {
                assert_eq!(
                    report["collections"]["items"]["documents"],
                    keys.len(),
                    "{name}: {report}"
                );
            }
        }
    }
}

#[test]
fn completed_rows_and_limits_precede_truncated_deflate() {
    // Two rows with revisions, with the second crossing byte 8192. The
    // incomplete final block already decodes to both newline delimiters.
    let bytes = part(
        &serde_json::json!({"hex": "1f8b0800000000000013edd9b10980300004c0de29c2d736b6592628a4b2b31024b8bb95e00816776bdc48dbfb959a3573dad1cfd4e59e0a00000000000000507e6bbcddbf7dbbff"}),
    );
    let temp = tempfile::tempdir().unwrap();
    let dump = temp.path().join("dump");
    fs::create_dir(&dump).unwrap();
    fs::write(dump.join("dump.json"), "{}").unwrap();
    fs::write(
        dump.join(format!("{STEM}.structure.json")),
        r#"{"parameters":{"name":"items","type":2}}"#,
    )
    .unwrap();
    fs::write(dump.join(format!("{STEM}.data.json.gz")), bytes).unwrap();
    let dest = temp.path().join("store.redb");
    for (limits, code, dropped) in [
        (&[][..], "corrupt_data_file", 2),
        (&["--max-expanded-bytes", "8192"], "dump_too_large", 1),
        (&["--max-record-bytes", "8170"], "record_too_large", 1),
    ] {
        for mode in [&["--dry-run"][..], &[]] {
            let out = import(&dump, &dest, &[mode, limits].concat());
            let report: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(out.status.code(), Some(3), "{report}");
            assert!(!dest.exists());
            assert_eq!(report["errors"][0]["code"], code, "{report}");
            assert_eq!(report["dropped"]["_rev"], dropped, "{report}");
        }
    }
}
