//! Adjacent gzip members, read the way the reference reader reads them.
//!
//! A data file holds one or more complete members with nothing between or
//! after them. Output reaches the line reader before a member's trailer is
//! checked. When the deflate data is damaged, the reader first hands on the
//! output that the compressed bytes before the damaged byte decode to, so
//! the result depends neither on the compression level nor on buffer sizes,
//! and only then fails. The zlib-rs backend detects the same damage at the
//! same byte as the zlib used by the reference reader.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use flate2::{Crc, Decompress, FlushDecompress, Status};

const INPUT_BUFFER: usize = 32 << 10;
/// flate2's limit on a zero-terminated header field; the extra field has a
/// u16 length.
const FIELD_LIMIT: usize = 65_535;

enum State {
    Header,
    Body,
    Trailer,
    Failed,
    Done,
}

pub(super) struct Members {
    path: PathBuf,
    input: BufReader<File>,
    inflate: Decompress,
    crc: Crc,
    /// File offsets of the current member's deflate data and of the next
    /// unconsumed byte.
    start: u64,
    offset: u64,
    state: State,
}

fn failure(kind: io::ErrorKind, message: &'static str) -> io::Error {
    io::Error::new(kind, message)
}

impl Members {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            input: BufReader::with_capacity(INPUT_BUFFER, File::open(path)?),
            inflate: Decompress::new(false),
            crc: Crc::new(),
            start: 0,
            offset: 0,
            state: State::Header,
        })
    }

    fn byte(&mut self, header: &mut Crc) -> io::Result<u8> {
        let mut byte = [0];
        self.bytes(&mut byte, header)?;
        Ok(byte[0])
    }

    fn bytes(&mut self, buffer: &mut [u8], header: &mut Crc) -> io::Result<()> {
        self.input.read_exact(buffer).map_err(|e| match e.kind() {
            io::ErrorKind::UnexpectedEof => failure(e.kind(), "Incomplete gzip member"),
            _ => e,
        })?;
        self.offset += buffer.len() as u64;
        header.update(buffer);
        Ok(())
    }

    /// Read one member header, with the reference reader's checks.
    fn header(&mut self) -> io::Result<()> {
        let mut crc = Crc::new();
        let mut fixed = [0; 10];
        self.bytes(&mut fixed, &mut crc)?;
        let flags = fixed[3];
        if fixed[..3] != [0x1f, 0x8b, 8] || flags & 0xe0 != 0 {
            return Err(failure(io::ErrorKind::InvalidData, "Invalid gzip header"));
        }
        if flags & 4 != 0 {
            let mut length = [0; 2];
            self.bytes(&mut length, &mut crc)?;
            let mut extra = vec![0; usize::from(u16::from_le_bytes(length))];
            self.bytes(&mut extra, &mut crc)?;
        }
        for field in [8, 16] {
            if flags & field == 0 {
                continue;
            }
            let mut length = 0;
            while self.byte(&mut crc)? != 0 {
                length += 1;
                if length > FIELD_LIMIT {
                    return Err(failure(
                        io::ErrorKind::InvalidData,
                        "Invalid gzip header field",
                    ));
                }
            }
        }
        if flags & 2 != 0 {
            let expected = (crc.sum() & 0xffff) as u16;
            let mut stored = [0; 2];
            self.bytes(&mut stored, &mut Crc::new())?;
            if u16::from_le_bytes(stored) != expected {
                return Err(failure(
                    io::ErrorKind::InvalidData,
                    "Invalid gzip header checksum",
                ));
            }
        }
        self.inflate.reset(false);
        self.crc.reset();
        self.start = self.offset;
        Ok(())
    }

    /// Check the trailer; then another member must follow, or the end.
    fn trailer(&mut self) -> io::Result<State> {
        let mut trailer = [0; 8];
        self.bytes(&mut trailer, &mut Crc::new())?;
        let [crc, size] = [&trailer[..4], &trailer[4..]]
            .map(|field| u32::from_le_bytes(field.try_into().expect("four bytes")));
        if crc != self.crc.sum() || size != self.crc.amount() {
            return Err(failure(io::ErrorKind::InvalidData, "Invalid gzip trailer"));
        }
        Ok(if self.input.fill_buf()?.is_empty() {
            State::Done
        } else {
            State::Header
        })
    }

    /// How much output the bytes of this member before the damaged one
    /// decode to. Decode the member again from its start, one byte at a time
    /// from `from`, the start of the input that failed.
    fn before_damage(&self, from: u64) -> io::Result<u64> {
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(self.start))?;
        let mut input = BufReader::with_capacity(INPUT_BUFFER, file);
        let mut inflate = Decompress::new(false);
        let mut sink = vec![0; INPUT_BUFFER];
        let mut position = self.start;
        loop {
            let buffer = input.fill_buf()?;
            if buffer.is_empty() {
                return Ok(inflate.total_out());
            }
            let take = match from.checked_sub(position) {
                Some(ahead) if ahead > 0 => buffer.len().min(ahead as usize),
                _ => 1,
            };
            let mut piece = &buffer[..take];
            loop {
                let (read, made) = (inflate.total_in(), inflate.total_out());
                if inflate
                    .decompress(piece, &mut sink, FlushDecompress::None)
                    .is_err()
                {
                    return Ok(made);
                }
                let used = (inflate.total_in() - read) as usize;
                let produced = inflate.total_out() - made;
                if used == 0 && produced == 0 && !piece.is_empty() {
                    return Ok(made);
                }
                piece = &piece[used..];
                // A match may span several writes even when its last input
                // byte was consumed. Drain it before attributing any output
                // to the next byte, which could be the damaged one.
                if piece.is_empty() && produced < sink.len() as u64 {
                    break;
                }
            }
            input.consume(take);
            position += take as u64;
        }
    }

    fn body(&mut self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            let from = self.offset;
            let input = self.input.fill_buf()?;
            // A full output buffer can leave a back-reference in progress
            // even after the last input byte. Drain it before reporting EOF.
            let eof = input.is_empty();
            let (read, made) = (self.inflate.total_in(), self.inflate.total_out());
            let status = self.inflate.decompress(input, out, FlushDecompress::None);
            let used = (self.inflate.total_in() - read) as usize;
            let produced = (self.inflate.total_out() - made) as usize;
            self.input.consume(used);
            self.offset += used as u64;
            match status {
                Ok(status) => {
                    self.crc.update(&out[..produced]);
                    if status == Status::StreamEnd {
                        self.state = State::Trailer;
                        return Ok(produced);
                    }
                    if produced > 0 {
                        return Ok(produced);
                    }
                    if eof {
                        return Err(failure(
                            io::ErrorKind::UnexpectedEof,
                            "Incomplete gzip member",
                        ));
                    }
                    if used == 0 {
                        return Err(failure(io::ErrorKind::InvalidData, "Stalled deflate data"));
                    }
                }
                Err(_) => {
                    let decoded = self.before_damage(from)?.saturating_sub(made);
                    self.state = State::Failed;
                    let keep = produced.min(usize::try_from(decoded).unwrap_or(usize::MAX));
                    return if keep > 0 { Ok(keep) } else { Err(damaged()) };
                }
            }
        }
    }

    fn step(&mut self, out: &mut [u8]) -> io::Result<Option<usize>> {
        match self.state {
            State::Header => {
                self.header()?;
                self.state = State::Body;
                Ok(None)
            }
            State::Body => self.body(out).map(Some),
            State::Trailer => {
                self.state = self.trailer()?;
                Ok(None)
            }
            State::Failed => Err(damaged()),
            State::Done => Ok(Some(0)),
        }
    }
}

fn damaged() -> io::Error {
    failure(io::ErrorKind::InvalidData, "Invalid deflate data")
}

impl Read for Members {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            match self.step(out) {
                Ok(Some(read)) if read > 0 || matches!(self.state, State::Done) => {
                    return Ok(read);
                }
                Ok(_) => {}
                Err(error) => {
                    if !matches!(self.state, State::Failed) {
                        self.state = State::Failed;
                    }
                    return Err(error);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "gzip_tests.rs"]
mod tests;
