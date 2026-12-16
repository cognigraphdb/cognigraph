//! Exact decoded keys for one collection during import preflight or export validation.
//! Small collections stay in memory. Otherwise sorted runs of keys go to a
//! private, unnamed file and are merged once the collection ends, so even
//! keys far apart are checked before the first send. Keys that arrive in
//! order extend one run, and a single run needs no merge.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::collections::binary_heap::PeekMut;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::ops::Range;
use std::os::unix::fs::FileExt;

/// A batch is sorted and written once it holds this many keys or bytes.
const BATCH: usize = 65_536;
const BATCH_BYTES: usize = 4 * 1024 * 1024;
/// The runs merged at a time, each read through its own buffer. More runs
/// than this are first merged into longer ones.
const FAN_IN: usize = 128;
const BUFFER: usize = 32 * 1024;

#[derive(Default)]
pub(super) struct DocumentKeys {
    pending: Vec<String>,
    bytes: usize,
    spilled: Option<Runs>,
}

pub(super) fn duplicate(name: &str) -> String {
    format!("duplicate document key in collection `{name}`")
}

#[derive(Debug)]
enum Stop {
    Duplicate,
    Failed(io::Error),
}

impl From<io::Error> for Stop {
    fn from(error: io::Error) -> Self {
        Self::Failed(error)
    }
}

impl Stop {
    fn describe(self, name: &str) -> String {
        match self {
            Self::Duplicate => duplicate(name),
            Self::Failed(error) => format!(
                "check the snapshot keys of `{name}`: {}",
                super::temporary_failure(&error)
            ),
        }
    }
}

impl DocumentKeys {
    /// A repeated key is reported here or by [`finish`](Self::finish).
    pub(super) fn insert(&mut self, name: &str, key: &str) -> Result<(), String> {
        self.bytes += key.len();
        self.pending.push(key.to_owned());
        if self.pending.len() >= BATCH || self.bytes >= BATCH_BYTES {
            self.spill().map_err(|stop| stop.describe(name))?;
        }
        Ok(())
    }

    pub(super) fn finish(mut self, name: &str) -> Result<(), String> {
        self.check().map_err(|stop| stop.describe(name))
    }

    fn check(&mut self) -> Result<(), Stop> {
        if self.spilled.is_none() {
            return sort_distinct(&mut self.pending);
        }
        self.spill()?;
        self.spilled
            .take()
            .map_or(Ok(()), |runs| runs.check(FAN_IN))
    }

    fn spill(&mut self) -> Result<(), Stop> {
        sort_distinct(&mut self.pending)?;
        let runs = match &mut self.spilled {
            Some(runs) => runs,
            none => none.insert(Runs::new()?),
        };
        runs.append(&self.pending)?;
        self.pending.clear();
        self.bytes = 0;
        Ok(())
    }
}

fn sort_distinct(keys: &mut [String]) -> Result<(), Stop> {
    if !keys.is_sorted() {
        keys.sort_unstable();
    }
    if keys.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(Stop::Duplicate);
    }
    Ok(())
}

/// Sorted runs of distinct keys in one temporary file, each key after its
/// length. A run ends where the next one starts.
struct Runs {
    file: BufWriter<File>,
    written: u64,
    starts: Vec<u64>,
    last: Vec<u8>,
}

impl Runs {
    fn new() -> io::Result<Self> {
        Ok(Self {
            file: BufWriter::with_capacity(BUFFER, tempfile::tempfile()?),
            written: 0,
            starts: Vec::new(),
            last: Vec::new(),
        })
    }

    /// Add sorted distinct keys, to the last run if they all follow it.
    fn append(&mut self, keys: &[String]) -> Result<(), Stop> {
        let Some(first) = keys.first().map(String::as_bytes) else {
            return Ok(());
        };
        if self.starts.is_empty() || first < self.last.as_slice() {
            self.starts.push(self.written);
        } else if first == self.last.as_slice() {
            return Err(Stop::Duplicate);
        }
        for key in keys {
            self.push(key.as_bytes())?;
        }
        Ok(())
    }

    fn push(&mut self, key: &[u8]) -> io::Result<()> {
        let length = u32::try_from(key.len()).map_err(io::Error::other)?;
        self.file.write_all(&length.to_le_bytes())?;
        self.file.write_all(key)?;
        self.written += 4 + u64::from(length);
        self.last.clear();
        self.last.extend_from_slice(key);
        Ok(())
    }

    fn ranges(&self) -> Vec<Range<u64>> {
        let ends = self.starts.iter().skip(1).chain([&self.written]);
        self.starts.iter().zip(ends).map(|(a, b)| *a..*b).collect()
    }

    /// Whether every key of every run is distinct.
    fn check(mut self, fan_in: usize) -> Result<(), Stop> {
        loop {
            self.file.flush()?;
            let file = self.file.get_ref();
            let ranges = self.ranges();
            if ranges.len() <= fan_in {
                if ranges.len() > 1 {
                    merge(file, &ranges, |_| Ok(()))?;
                }
                return Ok(());
            }
            let mut longer = Self::new()?;
            for group in ranges.chunks(fan_in) {
                longer.starts.push(longer.written);
                merge(file, group, |key| longer.push(key))?;
            }
            self = longer;
        }
    }
}

/// Pass the keys of these runs on in order, stopping at a repeated one.
fn merge(
    file: &File,
    runs: &[Range<u64>],
    mut each: impl FnMut(&[u8]) -> io::Result<()>,
) -> Result<(), Stop> {
    let mut readers: Vec<_> = runs.iter().map(|run| Run::new(file, run)).collect();
    let mut heads = BinaryHeap::with_capacity(readers.len());
    for (index, reader) in readers.iter_mut().enumerate() {
        let mut key = Vec::new();
        if reader.next(&mut key)? {
            heads.push(Reverse((key, index)));
        }
    }
    let mut previous: Option<Vec<u8>> = None;
    while let Some(mut head) = heads.peek_mut() {
        let Reverse((key, index)) = &mut *head;
        if previous.as_ref() == Some(key) {
            return Err(Stop::Duplicate);
        }
        each(key)?;
        // The old buffer is read into again.
        std::mem::swap(previous.get_or_insert_default(), key);
        if !readers[*index].next(key)? {
            PeekMut::pop(head);
        }
    }
    Ok(())
}

struct Run<'a> {
    reader: BufReader<Section<'a>>,
    left: u64,
}

impl<'a> Run<'a> {
    fn new(file: &'a File, range: &Range<u64>) -> Self {
        let at = range.start;
        Self {
            reader: BufReader::with_capacity(BUFFER, Section { file, at }),
            left: range.end - range.start,
        }
    }

    /// Read the next key into `key`; false at the end of the run.
    fn next(&mut self, key: &mut Vec<u8>) -> io::Result<bool> {
        if self.left == 0 {
            return Ok(false);
        }
        let mut length = [0; 4];
        self.reader.read_exact(&mut length)?;
        let length = u32::from_le_bytes(length);
        key.resize(length as usize, 0);
        self.reader.read_exact(key)?;
        self.left -= 4 + u64::from(length);
        Ok(true)
    }
}

/// The file from a position of its own, so runs can be read side by side.
struct Section<'a> {
    file: &'a File,
    at: u64,
}

impl Read for Section<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read_at(buffer, self.at)?;
        self.at += read as u64;
        Ok(read)
    }
}

#[cfg(test)]
#[path = "snapshot_keys_tests.rs"]
mod tests;
