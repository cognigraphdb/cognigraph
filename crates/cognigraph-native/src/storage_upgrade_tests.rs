//! A store of an earlier format is moved whole or not at all.

use std::cell::RefCell;
use std::fs::File;
use std::io;
use std::path::PathBuf;

use redb::TableHandle;
use serde_json::{Value, json};
use uuid::Uuid;

#[cfg(unix)]
use super::files::{keep_owner, permissions_for};
use super::*;
use crate::storage::{RedbStore, StoreOp, composite_key};
use crate::storage_rows::VectorWrite;
use crate::storage_rows::tests::{Rows, marked, rows, unmarked};

type Hook = Box<dyn FnMut(&Path) -> Result<()>>;

thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

/// Every step of a move comes by here with the path of the store.
pub(super) fn step(path: &Path) -> Result<()> {
    let hook = HOOK.take();
    let Some(mut hook) = hook else {
        return Ok(());
    };
    let result = hook(path);
    HOOK.set(Some(hook));
    result
}

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-storage-upgrade-{}", Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn store(&self) -> PathBuf {
        self.0.join("store.redb")
    }

    fn files(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.0).unwrap();
        let name = |entry: io::Result<fs::DirEntry>| entry.unwrap().file_name();
        let mut names: Vec<_> = entries.map(|e| name(e).into_string().unwrap()).collect();
        names.sort();
        names
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        HOOK.set(None);
        let _ = fs::remove_dir_all(&self.0);
    }
}

const TEXTS: [TableDefinition<'_, &str, &str>; 2] = [INDEXES, INDEX_ENTRIES];

fn documents() -> Vec<(String, Value)> {
    let docs = marked().into_iter().chain(unmarked()).enumerate();
    docs.map(|(n, doc)| (composite_key("docs", &format!("k{n:02}")), doc))
        .collect()
}

/// A row that is damaged, with a vector in its text.
const DAMAGED: (&str, &str) = ("docs\0damaged", r#"{"embedding":[1,2],"n":}"#);

/// A store as the format `version` has it.
fn earlier_store(path: &Path, version: u32) {
    let store = Database::create(path).unwrap();
    let txn = store.begin_write().unwrap();
    {
        let mut meta = txn.open_table(META).unwrap();
        meta.insert("schema_version", version).unwrap();
        meta.insert("data_generation", 17).unwrap();
        let mut collections = txn.open_table(COLLECTIONS).unwrap();
        collections.insert("docs", 0).unwrap();
        collections.insert("links", 1).unwrap();
        let mut table = txn.open_table(DOCUMENTS).unwrap();
        for (key, doc) in documents() {
            table
                .insert(key.as_str(), doc.to_string().as_str())
                .unwrap();
        }
        table.insert(DAMAGED.0, DAMAGED.1).unwrap();
        let edge = json!({"_from": "docs/k00", "_to": "docs/k01", "embedding": [0.5]});
        table.insert("links\0l", edge.to_string().as_str()).unwrap();
        if version >= 2 {
            let mut identity = txn.open_table(IDENTITY).unwrap();
            for key in ["database_id", "data_revision", "collection_revision\0docs"] {
                identity
                    .insert(key, Uuid::new_v4().to_string().as_str())
                    .unwrap();
            }
        }
        if version >= 3 {
            for table in TEXTS {
                let mut table = txn.open_table(table).unwrap();
                for n in 0..40 {
                    let (key, text) = (format!("docs\0n\0{n:02}"), format!("text {n}"));
                    table.insert(key.as_str(), text.as_str()).unwrap();
                }
            }
        }
    }
    txn.commit().unwrap();
}

/// The rows that the current format has for the same documents.
fn expected() -> Rows {
    let store = Database::builder()
        .create_with_backend(redb::backends::InMemoryBackend::new())
        .unwrap();
    let txn = store.begin_write().unwrap();
    {
        let mut tables = DocumentTables::open(&txn).unwrap();
        for (key, doc) in documents() {
            tables.put(&key, &doc, VectorWrite::Given).unwrap();
        }
        tables.put_text(DAMAGED.0, DAMAGED.1).unwrap();
        let edge = json!({"_from": "docs/k00", "_to": "docs/k01", "embedding": [0.5]});
        tables.put("links\0l", &edge, VectorWrite::Given).unwrap();
    }
    txn.commit().unwrap();
    rows(&store)
}

fn texts(store: &Database, table: TableDefinition<'_, &str, &str>) -> Vec<(String, String)> {
    let txn = store.begin_read().unwrap();
    let Ok(table) = txn.open_table(table) else {
        return Vec::new();
    };
    let rows = table.iter().unwrap().map(|row| {
        let (key, text) = row.unwrap();
        (key.value().to_string(), text.value().to_string())
    });
    rows.collect()
}

fn format(store: &Database) -> Option<u32> {
    super::version(&store.begin_read().unwrap()).unwrap()
}

/// Everything that a move leaves as it was, but for the documents.
fn the_rest(store: &Database) -> Vec<Vec<(String, String)>> {
    [IDENTITY, INDEXES, INDEX_ENTRIES]
        .map(|table| texts(store, table))
        .to_vec()
}

/// The store at `path` is still the one of `version` that it was.
fn assert_earlier(path: &Path, version: u32, rest: &[Vec<(String, String)>], context: &str) {
    let store = Database::open(path).unwrap();
    assert_eq!(format(&store), Some(version), "{context}");
    let texts = texts(&store, DOCUMENTS);
    assert_eq!(texts.len(), documents().len() + 2, "{context}");
    for (key, doc) in documents() {
        let row = texts.iter().find(|(row, _)| *row == key).unwrap();
        assert_eq!(row.1, doc.to_string(), "{context}");
    }
    assert_eq!(the_rest(&store), rest, "{context}");
}

fn assert_moved(store: &Database, context: &str) {
    assert_eq!(format(store), Some(SCHEMA_VERSION));
    assert_eq!(rows(store), expected(), "{context}");
    let txn = store.begin_read().unwrap();
    let meta = txn.open_table(META).unwrap();
    assert_eq!(meta.get("data_generation").unwrap().unwrap().value(), 17);
    let collections = txn.open_table(COLLECTIONS).unwrap();
    assert_eq!(collections.get("links").unwrap().unwrap().value(), 1);
    assert_eq!(collections.len().unwrap(), 2);
}

#[test]
fn a_moved_store_has_the_rows_that_the_current_format_writes() {
    for version in 1..=3 {
        let dir = Dir::new();
        earlier_store(&dir.store(), version);
        let before = the_rest(&Database::open(dir.store()).unwrap());
        let store = open_current(&dir.store(), None).unwrap();
        assert_moved(&store, &format!("format {version}"));
        let after = the_rest(&store);
        assert_eq!(after[1..], before[1..], "indexes of format {version}");
        if version == 3 {
            assert_eq!(after[0], before[0], "the data is the same");
        } else {
            // Earlier formats name neither, or do not keep it up.
            let names: Vec<_> = after[0].iter().map(|(key, _)| key.as_str()).collect();
            assert_eq!(names, ["data_revision", "database_id"]);
            assert!(before[0].iter().all(|row| !after[0].contains(row)));
        }
        assert_eq!(dir.files(), ["store.redb"]);
        drop(store);
        let again = RedbStore::open(&dir.store()).unwrap();
        assert_moved(&again.db, "opened again");
    }
}

#[test]
fn a_store_that_has_the_current_format_is_not_moved() {
    let dir = Dir::new();
    drop(RedbStore::open(&dir.store()).unwrap());
    // Someone put the store in the place of the one that a move was stopped of.
    fs::write(upgrade_path(&dir.store()), "old documents").unwrap();
    fs::write(dir.0.join("other.redb.upgrade"), "of another store").unwrap();
    HOOK.set(Some(Box::new(|_| panic!("a move"))));
    drop(RedbStore::open(&dir.store()).unwrap());
    assert_eq!(dir.files(), ["other.redb.upgrade", "store.redb"]);
    fs::remove_file(dir.0.join("other.redb.upgrade")).unwrap();
    assert_eq!(upgrade_store(&dir.store()).unwrap(), None);
    assert_eq!(dir.files(), ["store.redb"]);
}

/// Counts the steps of a move, and gives how many there are.
fn steps() -> usize {
    let dir = Dir::new();
    earlier_store(&dir.store(), 3);
    let count = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = count.clone();
    HOOK.set(Some(Box::new(move |_| {
        counted.set(counted.get() + 1);
        Ok(())
    })));
    open_current(&dir.store(), None).unwrap();
    assert!(
        count.get() > 12,
        "{count:?}: several commits for each table"
    );
    count.get()
}

/// The hook that lets `before` steps pass and refuses the next.
fn stop_after(before: usize) {
    let mut left = before;
    HOOK.set(Some(Box::new(move |_| {
        if left == 0 {
            return Err(store_err("no space left"));
        }
        left -= 1;
        Ok(())
    })));
}

#[test]
fn a_move_that_fails_at_any_step_leaves_the_store_as_it_was() {
    let steps = steps();
    for passed in 0..steps {
        let dir = Dir::new();
        earlier_store(&dir.store(), 3);
        let rest = the_rest(&Database::open(dir.store()).unwrap());
        stop_after(passed);
        let error = open_current(&dir.store(), None).unwrap_err().to_string();
        HOOK.set(None);
        assert!(error.contains("no space left"), "{error}");
        assert_eq!(dir.files(), ["store.redb"], "after {passed} steps");
        if passed + 1 < steps {
            assert!(error.contains("store.redb could not be moved"), "{error}");
            assert!(error.contains("is as it was"), "{error}");
            assert_earlier(&dir.store(), 3, &rest, &format!("after {passed} steps"));
        } else {
            assert!(!error.contains("is as it was"), "{error}");
            assert!(error.contains("store.redb has format 4 now"), "{error}");
        }
        // The next start moves it, or finds it moved.
        let store = open_current(&dir.store(), None).unwrap();
        assert_moved(&store, &format!("after {passed} steps"));
        assert_eq!(the_rest(&store), rest);
    }
}

/// What a killed server leaves is what the files are at that moment. Each is
/// opened again, by the version that made it and by this one.
#[test]
fn a_move_that_is_killed_at_any_step_loses_nothing() {
    let dir = Dir::new();
    earlier_store(&dir.store(), 3);
    let rest = the_rest(&Database::open(dir.store()).unwrap());
    let found = std::rc::Rc::new(RefCell::new(Vec::new()));
    let kept = found.clone();
    HOOK.set(Some(Box::new(move |path| {
        let killed = Dir::new();
        for file in [path.to_path_buf(), upgrade_path(path)] {
            if file.exists() {
                fs::copy(&file, killed.0.join(file.file_name().unwrap())).unwrap();
            }
        }
        kept.borrow_mut().push(killed);
        Ok(())
    })));
    drop(open_current(&dir.store(), None).unwrap());
    HOOK.set(None);
    let found = found.take();
    let renamed = found.len() - 1;
    for (step, killed) in found.iter().enumerate() {
        let context = format!("killed at step {step}");
        if step < renamed {
            assert_earlier(&killed.store(), 3, &rest, &context);
        }
        let store = open_current(&killed.store(), None).unwrap();
        assert_moved(&store, &context);
        assert_eq!(the_rest(&store), rest, "{context}");
        assert_eq!(killed.files(), ["store.redb"], "{context}");
    }
}

/// A copy that a stopped move left may be older than the store.
#[test]
fn what_an_earlier_move_left_behind_is_never_used() {
    for left in [&b""[..], b"no store", &[0; 8192]] {
        let dir = Dir::new();
        earlier_store(&dir.store(), 3);
        fs::write(upgrade_path(&dir.store()), left).unwrap();
        assert_moved(&open_current(&dir.store(), None).unwrap(), "a broken copy");
    }
    let dir = Dir::new();
    earlier_store(&dir.store(), 3);
    let other = RedbStore::open(&upgrade_path(&dir.store())).unwrap();
    let doc = json!({"other": true});
    let put = StoreOp::PutDocument {
        collection: "other",
        key: "o",
        doc: &doc,
        vector: VectorWrite::Given,
    };
    other.apply(&[put]).unwrap();
    drop(other);
    assert_moved(&open_current(&dir.store(), None).unwrap(), "a whole copy");
    assert_eq!(dir.files(), ["store.redb"]);
}

#[test]
fn no_one_else_opens_a_store_while_it_is_moved() {
    let dir = Dir::new();
    earlier_store(&dir.store(), 3);
    HOOK.set(Some(Box::new(|path| {
        assert!(Database::open(path).is_err(), "the store is locked");
        Ok(())
    })));
    let store = open_current(&dir.store(), None).unwrap();
    HOOK.set(None);
    assert!(Database::open(dir.store()).is_err());
    assert_moved(&store, "locked");
}

#[cfg(unix)]
#[test]
fn the_new_file_has_the_place_and_the_permissions_of_the_old_one() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    for mode in [0o600, 0o640, 0o666] {
        let dir = Dir::new();
        let real = dir.0.join("real.redb");
        earlier_store(&real, 3);
        fs::set_permissions(&real, fs::Permissions::from_mode(mode)).unwrap();
        symlink("real.redb", dir.store()).unwrap();
        assert_eq!(upgrade_store(&dir.store()).unwrap(), Some(3));
        assert_eq!(dir.files(), ["real.redb", "store.redb"]);
        assert!(fs::symlink_metadata(dir.store()).unwrap().is_symlink());
        let after = fs::symlink_metadata(&real).unwrap().permissions().mode();
        assert_eq!(after & 0o777, mode);
        assert_moved(&Database::open(&real).unwrap(), "behind a link");
    }
}

/// The move ends with a write of the directory, so one that cannot do that does
/// not begin.
#[cfg(unix)]
#[test]
fn a_directory_that_cannot_be_written_to_the_disk_is_found_before_the_move() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Dir::new();
    earlier_store(&dir.store(), 3);
    let rest = the_rest(&Database::open(dir.store()).unwrap());
    let permit = |mode| fs::set_permissions(&dir.0, fs::Permissions::from_mode(mode)).unwrap();
    permit(0o300);
    // The administrator may read every directory.
    let is_administrator = File::open(&dir.0).is_ok();
    let error = open_current(&dir.store(), None).err();
    permit(0o700);
    if is_administrator {
        return;
    }
    let error = error.expect("the move does not begin").to_string();
    assert!(error.contains("is as it was"), "{error}");
    assert_eq!(dir.files(), ["store.redb"]);
    assert_earlier(&dir.store(), 3, &rest, "not begun");
}

/// Who moves a store may not be who owns it.
#[cfg(unix)]
#[test]
fn a_file_is_never_open_to_a_group_that_the_old_one_was_closed_to() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    const ADMINISTRATOR: u32 = 0;
    const NO_GROUP_OF_MINE: u32 = 987_654;
    let dir = Dir::new();
    let path = dir.0.join("new");
    let file = File::create(&path).unwrap();
    let mine = file.metadata().unwrap();
    if mine.uid() == ADMINISTRATOR {
        return;
    }
    let output = std::process::Command::new("id").arg("-G").output().unwrap();
    let groups = String::from_utf8(output.stdout).unwrap();
    let groups = groups.split_whitespace().map(|id| id.parse().unwrap());
    let mode = |kept: bool| {
        let old = fs::Permissions::from_mode(0o664);
        permissions_for(old, kept).mode() & 0o777
    };
    for group in groups.take(3) {
        let kept = keep_owner((ADMINISTRATOR, group), &file, &path).unwrap();
        assert!(kept, "the group of {group} is kept without the owner");
        assert_eq!(file.metadata().unwrap().gid(), group);
        assert_eq!(mode(kept), 0o664);
    }
    let kept = keep_owner((mine.uid(), NO_GROUP_OF_MINE), &file, &path).unwrap();
    assert!(!kept);
    assert_eq!(mode(kept), 0o604);
}

#[test]
fn only_a_store_that_this_version_knows_is_upgraded() {
    let dir = Dir::new();
    let missing = upgrade_store(&dir.store()).unwrap_err().to_string();
    assert!(missing.contains("not a store file"), "{missing}");
    assert!(dir.files().is_empty(), "nothing is created");

    drop(Database::create(dir.store()).unwrap());
    let other = upgrade_store(&dir.store()).unwrap_err().to_string();
    assert!(other.contains("not a CogniGraph store"), "{other}");

    earlier_store(&dir.store(), SCHEMA_VERSION + 1);
    let newer = upgrade_store(&dir.store()).unwrap_err().to_string();
    assert!(newer.contains("is newer than supported"), "{newer}");
    assert_eq!(earlier_format(&dir.store()).unwrap_err().to_string(), newer);
    let opened = RedbStore::open(&dir.store()).err().unwrap().to_string();
    assert!(opened.contains("is newer than supported"), "{opened}");

    fs::remove_file(dir.store()).unwrap();
    earlier_store(&dir.store(), 1);
    let before = fs::read(dir.store()).unwrap();
    assert_eq!(earlier_format(&dir.store()).unwrap(), Some(1));
    assert_eq!(fs::read(dir.store()).unwrap(), before, "only read");
    assert_eq!(upgrade_store(&dir.store()).unwrap(), Some(1));
    let moved = fs::read(dir.store()).unwrap();
    assert_eq!(earlier_format(&dir.store()).unwrap(), None);
    assert_eq!(upgrade_store(&dir.store()).unwrap(), None);
    assert_eq!(fs::read(dir.store()).unwrap(), moved, "only read");
}

/// Every table of a store is copied: one that is added has to be too.
#[test]
fn a_move_knows_every_table() {
    let dir = Dir::new();
    let store = RedbStore::open(&dir.store()).unwrap();
    let txn = store.db.begin_read().unwrap();
    let mut names: Vec<_> = txn
        .list_tables()
        .unwrap()
        .map(|table| table.name().to_string())
        .collect();
    names.sort();
    let known = [
        "collections",
        "documents",
        "identity",
        "index_entries",
        "indexes",
        "meta",
        "vectors",
    ];
    assert_eq!(names, known);
}
