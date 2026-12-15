//! Offline `store` commands for a store that holds a document row the JSON
//! parser cannot read: list such rows and the rows that share a value under
//! a unique index, write one row's stored text to a new file, or write a new
//! store without one unreadable row. No server is involved, no row of the
//! source store is written, and a store another process holds open is
//! refused. New files never replace a file: the exported row is created
//! owner-only, and the new store gets the source store's mode.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use cognigraph_native::UniqueConflict;
use cognigraph_native::repair::{OfflineStore, UnreadableRow};

use crate::arangodump::publish::{self, Publication, Staging, link_new};

/// Exit status of `store check` when it found unreadable rows.
const EXIT_UNREADABLE: i32 = 3;
/// Exit status of `store check` when every row can be read but some rows
/// share a value under a unique index.
const EXIT_SHARED: i32 = 4;

#[derive(Debug, Clone, PartialEq)]
pub enum StoreCommand {
    Check {
        store: String,
    },
    ExportRow {
        store: String,
        collection: String,
        key: String,
        out: String,
    },
    RemoveRow {
        store: String,
        collection: String,
        key: String,
        output: String,
    },
}

/// A refused path is a usage error (exit 2). Other failures before
/// publication exit 1. A published store has its own outcome.
enum Stop {
    Usage(String),
    Failed(String),
}

fn failed(error: impl std::fmt::Display) -> Stop {
    Stop::Failed(error.to_string())
}

/// Run one command and return the process exit status.
pub(crate) fn run(command: &StoreCommand) -> i32 {
    let result = match command {
        StoreCommand::Check { store } => check(Path::new(store)),
        StoreCommand::ExportRow {
            store,
            collection,
            key,
            out,
        } => export_row(Path::new(store), collection, key, Path::new(out)).map(|()| 0),
        StoreCommand::RemoveRow {
            store,
            collection,
            key,
            output,
        } => remove_row(Path::new(store), collection, key, Path::new(output)),
    };
    match result {
        Ok(code) => code,
        Err(Stop::Usage(message)) => {
            eprintln!("error: {message}");
            2
        }
        Err(Stop::Failed(message)) => {
            eprintln!("error: {message}");
            1
        }
    }
}

fn open(store: &Path) -> Result<OfflineStore, Stop> {
    if !store.is_file() {
        return Err(Stop::Usage(format!(
            "{} is not a store file",
            store.display()
        )));
    }
    let opened = OfflineStore::open(store).map_err(failed)?;
    if opened.recovered() {
        eprintln!(
            "note: {} was not closed cleanly (its server was killed); it was recovered in place, \
             as the server would on its next start, and no row changed",
            store.display()
        );
    }
    Ok(opened)
}

fn check(store: &Path) -> Result<i32, Stop> {
    let opened = open(store)?;
    let rows = opened.unreadable_rows().map_err(failed)?;
    let shared = opened.shared_unique_values().map_err(failed)?;
    let mut out = io::stdout().lock();
    for row in &rows {
        writeln!(out, "{}", line(row)).map_err(failed)?;
    }
    for set in &shared {
        writeln!(out, "{}", shared_line(set)).map_err(failed)?;
    }
    drop(out);
    if rows.is_empty() {
        eprintln!("every document row of {} can be read", store.display());
    } else {
        eprintln!(
            "{} unreadable row{} in {}",
            rows.len(),
            if rows.len() == 1 { "" } else { "s" },
            store.display()
        );
    }
    if shared.is_empty() {
        eprintln!(
            "no two rows of {} share a value under a unique index",
            store.display()
        );
    } else {
        eprintln!(
            "{} {} of rows share a value under a unique index in {}; keep one row of each \
             and change or remove the others",
            shared.len(),
            if shared.len() == 1 { "set" } else { "sets" },
            store.display()
        );
    }
    Ok(if !rows.is_empty() {
        EXIT_UNREADABLE
    } else if !shared.is_empty() {
        EXIT_SHARED
    } else {
        0
    })
}

/// `collection/key<TAB>N bytes<TAB>error`, one row per line, each name
/// [`escaped`] and the collection's own `/` too, so the first bare `/` ends
/// the collection.
fn line(row: &UnreadableRow) -> String {
    format!(
        "{}/{}\t{} bytes\t{}",
        escaped(&row.collection, true),
        escaped(&row.key, false),
        row.bytes,
        escaped(&row.error, false)
    )
}

/// `shared<TAB>collection<TAB>index<TAB>key<TAB>key…`, one set of rows that
/// hold the same value per line, keys in order, each name [`escaped`].
fn shared_line(set: &UniqueConflict) -> String {
    let keys: Vec<String> = set.keys.iter().map(|key| escaped(key, false)).collect();
    format!(
        "shared\t{}\t{}\t{}",
        escaped(&set.collection, false),
        escaped(&set.index, false),
        keys.join("\t")
    )
}

/// A name as `store check` prints it: a backslash, tab, line feed and
/// carriage return as `\\`, `\t`, `\n` and `\r`, any other control character
/// and the line and paragraph separators as `\u{hex}`, a `/` as `\/` when
/// `slash` is set, and every other character as it is. A record then holds
/// no separator it did not put there, an ordinary name reads as it is, and
/// decoding gives back the stored name exactly.
fn escaped(text: &str, slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '/' if slash => out.push_str("\\/"),
            c if c.is_control() || c == '\u{2028}' || c == '\u{2029}' => {
                out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out
}

fn export_row(store: &Path, collection: &str, key: &str, out: &Path) -> Result<(), Stop> {
    refuse_existing(out)?;
    let text = open(store)?
        .raw_row(collection, key)
        .map_err(failed)?
        .ok_or_else(|| Stop::Failed(format!("no stored document `{collection}/{key}`")))?;
    write_private(out, text.as_bytes())
        .map_err(|e| Stop::Failed(format!("{}: {e}", out.display())))?;
    eprintln!(
        "wrote {} bytes of `{collection}/{key}` to {}",
        text.len(),
        out.display()
    );
    Ok(())
}

fn remove_row(store: &Path, collection: &str, key: &str, output: &Path) -> Result<i32, Stop> {
    refuse_existing(output)?;
    let source = open(store)?;
    let at = |e: io::Error| Stop::Failed(format!("{}: {e}", output.display()));
    let staging = Staging::create_for(output, "repair").map_err(at)?;
    source
        .write_without(store, &staging.store(), collection, key)
        .map_err(failed)?;
    drop(source);
    let mode = fs::metadata(store).map_err(failed)?.permissions();
    fs::set_permissions(staging.store(), mode).map_err(at)?;
    if let Publication::Unconfirmed(error) = link_new(&staging.store(), output).map_err(at)? {
        eprintln!("{}", publish::sync_warning(output, &error));
        return Ok(publish::EXIT_DURABILITY_UNCONFIRMED);
    }
    eprintln!(
        "wrote {} without `{collection}/{key}`; {} is unchanged",
        output.display(),
        store.display()
    );
    Ok(0)
}

fn refuse_existing(path: &Path) -> Result<(), Stop> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(Stop::Usage(format!(
            "{} already exists; it is never replaced",
            path.display()
        ))),
        Err(e) => Err(Stop::Failed(format!("{}: {e}", path.display()))),
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
#[path = "store_repair_tests.rs"]
mod tests;
