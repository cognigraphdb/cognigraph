//! `store check` through the real binary on stores whose names hold a tab, a
//! line feed, a carriage return, a backslash, another control character or a
//! line separator: each record stays on one line with the documented number
//! of fields, and decoding the escapes gives back the exact collection, index
//! and keys the store holds. Ordinary names are printed as they are.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::NativeBackend;
use redb::{Database, TableDefinition};
use serde_json::json;

const DOCUMENTS: TableDefinition<'_, &str, &str> = TableDefinition::new("documents");

const COLLECTION: &str = "it\tems\\";
const INDEX: &str = "by\tvec\ntor";

fn check(store: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cognigraph"))
        .env_remove("COGNIGRAPH_URL")
        .env_remove("COGNIGRAPH_TOKEN")
        .args(["store", "check"])
        .arg(store)
        .output()
        .unwrap()
}

/// A store whose collection and unique index (over `embedding`) have awkward
/// names, the first holder of each value written through Native and the
/// second, `raw` (key, embedding), plus any `broken` (collection, key, text)
/// rows, written straight into the documents table.
fn store(
    dir: &Path,
    holders: &[(&str, [i64; 2])],
    raw: &[(&str, [i64; 2])],
    broken: &[(&str, &str, &str)],
) -> PathBuf {
    let path = dir.join("data.redb");
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let backend = NativeBackend::open(&path).unwrap();
            backend
                .ensure_collection(COLLECTION, CollectionType::Document)
                .await
                .unwrap();
            let def = IndexDef {
                index_type: IndexType::Persistent,
                fields: vec!["embedding".into()],
                unique: true,
                sparse: true,
                name: Some(INDEX.into()),
            };
            backend.ensure_index(COLLECTION, &def).await.unwrap();
            for (key, embedding) in holders {
                backend
                    .create_document(COLLECTION, json!({"_key": key, "embedding": embedding}))
                    .await
                    .unwrap();
            }
        });
    let db = Database::create(&path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut table = txn.open_table(DOCUMENTS).unwrap();
        for (key, embedding) in raw {
            let text = json!({"_key": key, "embedding": embedding}).to_string();
            table
                .insert(format!("{COLLECTION}\u{0}{key}").as_str(), text.as_str())
                .unwrap();
        }
        for (collection, key, text) in broken {
            table
                .insert(format!("{collection}\u{0}{key}").as_str(), *text)
                .unwrap();
        }
    }
    txn.commit().unwrap();
    path
}

/// One character of a field, and whether it was written as an escape.
type Field = Vec<(char, bool)>;

/// Split one output line into tab-separated fields and decode the escapes
/// the recovery guide documents. Panics on anything else after a backslash.
fn fields(line: &str) -> Vec<Field> {
    let mut out = vec![Field::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\t' => out.push(Field::new()),
            '\n' | '\r' => panic!("raw line break inside a record: {line:?}"),
            '\\' => {
                let decoded = match chars.next() {
                    Some('\\') => '\\',
                    Some('t') => '\t',
                    Some('n') => '\n',
                    Some('r') => '\r',
                    Some('/') => '/',
                    Some('u') => {
                        assert_eq!(chars.next(), Some('{'), "{line:?}");
                        let hex: String = chars.by_ref().take_while(|c| *c != '}').collect();
                        char::from_u32(u32::from_str_radix(&hex, 16).unwrap()).unwrap()
                    }
                    other => panic!("unknown escape {other:?} in {line:?}"),
                };
                out.last_mut().unwrap().push((decoded, true));
            }
            c => out.last_mut().unwrap().push((c, false)),
        }
    }
    out
}

fn text(field: &[(char, bool)]) -> String {
    field.iter().map(|(c, _)| c).collect()
}

/// A shared-set line as (collection, index, keys).
fn shared(line: &str) -> (String, String, Vec<String>) {
    let fields = fields(line);
    assert!(fields.len() >= 5, "{line:?}");
    assert_eq!(text(&fields[0]), "shared");
    (
        text(&fields[1]),
        text(&fields[2]),
        fields[3..].iter().map(|f| text(f)).collect(),
    )
}

/// An unreadable-row line as (collection, key, size, error); the collection
/// ends at the first `/` that is not an escape.
fn unreadable(line: &str) -> (String, String, String, String) {
    let fields = fields(line);
    assert_eq!(fields.len(), 3, "{line:?}");
    let slash = fields[0]
        .iter()
        .position(|&(c, escaped)| c == '/' && !escaped)
        .unwrap_or_else(|| panic!("no separator in {line:?}"));
    (
        text(&fields[0][..slash]),
        text(&fields[0][slash + 1..]),
        text(&fields[1]),
        text(&fields[2]),
    )
}

fn output(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[test]
fn shared_sets_decode_to_the_exact_names_and_keys() {
    let temp = tempfile::tempdir().unwrap();
    let path = store(
        temp.path(),
        &[
            ("x\ty\nz", [1, 2]),
            ("back\\slash", [3, 4]),
            ("plain", [5, 6]),
            ("ctl\u{1}\u{2028}", [7, 8]),
        ],
        &[
            ("a", [1, 2]),
            ("b\rc", [3, 4]),
            ("d", [5, 6]),
            ("e\\t", [7, 8]),
        ],
        &[],
    );
    let before = std::fs::read(&path).unwrap();
    let result = check(&path);
    let stderr = output(&result.stderr);
    assert_eq!(result.status.code(), Some(4), "{stderr}");
    let stdout = output(&result.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 4, "one line per set: {stdout:?}");
    assert!(stderr.contains("4 sets of rows share a value"), "{stderr}");
    let sets: Vec<_> = lines.iter().map(|line| shared(line)).collect();
    let expect = |keys: &[&str]| {
        (
            COLLECTION.to_string(),
            INDEX.to_string(),
            keys.iter().map(|k| k.to_string()).collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        sets,
        [
            expect(&["a", "x\ty\nz"]),
            expect(&["b\rc", "back\\slash"]),
            expect(&["ctl\u{1}\u{2028}", "e\\t"]),
            expect(&["d", "plain"]),
        ]
    );
    // The exact escaped text, with the ordinary keys as they are.
    assert_eq!(
        lines,
        [
            "shared\tit\\tems\\\\\tby\\tvec\\ntor\ta\tx\\ty\\nz",
            "shared\tit\\tems\\\\\tby\\tvec\\ntor\tb\\rc\tback\\\\slash",
            "shared\tit\\tems\\\\\tby\\tvec\\ntor\tctl\\u{1}\\u{2028}\te\\\\t",
            "shared\tit\\tems\\\\\tby\\tvec\\ntor\td\tplain",
        ]
    );
    assert!(
        std::fs::read(&path).unwrap() == before,
        "store check wrote the store"
    );
}

#[test]
fn an_unreadable_row_decodes_to_its_collection_and_key() {
    let temp = tempfile::tempdir().unwrap();
    let path = store(
        temp.path(),
        &[("x\ty", [1, 2])],
        &[("a", [1, 2])],
        &[
            (COLLECTION, "bro/ken\tkey\nrow", "{\"_key\":\"k\","),
            ("odd/name", "k", "{"),
            ("items", "ctl", "{\"a\":\"x\ty\"}"),
        ],
    );
    let result = check(&path);
    let stderr = output(&result.stderr);
    assert_eq!(result.status.code(), Some(3), "{stderr}");
    let stdout = output(&result.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines.len(),
        4,
        "three unreadable rows and one set: {stdout:?}"
    );
    let first = unreadable(lines[0]);
    assert_eq!(
        (first.0.as_str(), first.1.as_str(), first.2.as_str()),
        (COLLECTION, "bro/ken\tkey\nrow", "12 bytes")
    );
    assert!(lines[0].starts_with("it\\tems\\\\/bro/ken\\tkey\\nrow\t12 bytes\t"));
    // The parser's error is escaped too: this one holds backslashes.
    let control = unreadable(lines[1]);
    assert_eq!((control.0.as_str(), control.1.as_str()), ("items", "ctl"));
    assert!(
        control
            .3
            .starts_with("control character (\\u0000-\\u001F) found"),
        "{stdout:?}"
    );
    assert!(lines[1].contains("(\\\\u0000-\\\\u001F)"), "{stdout:?}");
    // A collection an earlier version stored with `/` in its name keeps it
    // escaped, so the first bare `/` still ends the collection.
    let second = unreadable(lines[2]);
    assert_eq!(
        (second.0.as_str(), second.1.as_str(), second.2.as_str()),
        ("odd/name", "k", "1 bytes")
    );
    assert!(
        lines[2].starts_with("odd\\/name/k\t1 bytes\t"),
        "{stdout:?}"
    );
    assert_eq!(
        shared(lines[3]),
        (
            COLLECTION.to_string(),
            INDEX.to_string(),
            vec!["a".to_string(), "x\ty".to_string()]
        )
    );
}
