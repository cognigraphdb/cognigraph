//! The pattern matcher of LuaJIT 2.1's `lib_string.c` (`match` and its
//! helpers; licence in `LICENSE-LUAJIT`), with offsets in place of pointers. Reading past either end
//! gives 0, as reading the C strings' terminators does, so a pattern ends at
//! its first zero byte. Nothing here touches Lua: the caller hands in byte
//! slices and turns captures into Lua values.

use crate::host::{BYTES_PER_STEP, Meter, Stopped};

/// LuaJIT's `LUA_MAXCAPTURES`.
pub(super) const MAX_CAPTURES: usize = 32;
/// LuaJIT's `LJ_MAX_XLEVEL`: deeper matching is "pattern too complex".
const MAX_DEPTH: u32 = 200;
/// Bytes of a class read between two checks. A class can be as long as the
/// pattern, and a match reads it again for every byte of the subject.
const CLASS_BYTES: usize = 1 << 12;
const UNFINISHED: isize = -1;
const POSITION: isize = -2;

/// Why a match could not finish. Neither owns anything, so the caller can
/// raise a Lua error with no Rust value left to drop.
#[derive(Clone, Copy, Debug)]
pub(super) enum Fault {
    /// LuaJIT raises this at its caller.
    Pattern(&'static str),
    /// The execution control asked the script to stop.
    Stop,
}

impl From<Stopped> for Fault {
    fn from(_: Stopped) -> Self {
        Self::Stop
    }
}

fn pattern_error(message: &'static str) -> Fault {
    Fault::Pattern(message)
}

pub(super) struct Matcher<'a> {
    pub(super) src: &'a [u8],
    pat: &'a [u8],
    pub(super) level: usize,
    depth: u32,
    capture: [(usize, isize); MAX_CAPTURES],
    meter: &'a Meter,
}

/// A capture's value: text of the subject, or a position (1-based).
pub(super) enum Capture {
    Text(usize, usize),
    Position(usize),
}

impl<'a> Matcher<'a> {
    pub(super) fn new(src: &'a [u8], pat: &'a [u8], meter: &'a Meter) -> Self {
        Self {
            src,
            pat,
            level: 0,
            depth: 0,
            capture: [(0, 0); MAX_CAPTURES],
            meter,
        }
    }

    #[inline(always)]
    fn p(&self, index: usize) -> u8 {
        self.pat.get(index).copied().unwrap_or(0)
    }

    #[inline(always)]
    fn s(&self, index: usize) -> u8 {
        self.src.get(index).copied().unwrap_or(0)
    }

    /// One attempt at `start`, from pattern offset `pattern`.
    pub(super) fn attempt(&mut self, start: usize, pattern: usize) -> Result<Option<usize>, Fault> {
        self.level = 0;
        self.depth = 0;
        self.do_match(start, pattern)
    }

    fn check_capture(&self, l: u8) -> Result<usize, Fault> {
        let l = isize::from(l) - isize::from(b'1');
        if l < 0 || l as usize >= self.level || self.capture[l as usize].1 == UNFINISHED {
            return Err(pattern_error("invalid capture index"));
        }
        Ok(l as usize)
    }

    fn capture_to_close(&self) -> Result<usize, Fault> {
        (0..self.level)
            .rev()
            .find(|&level| self.capture[level].1 == UNFINISHED)
            .ok_or_else(|| pattern_error("invalid pattern capture"))
    }

    /// Before each byte of a class: a check every `CLASS_BYTES` of the pattern.
    #[inline(always)]
    fn class_byte(&self, p: usize) -> Result<(), Stopped> {
        if p.is_multiple_of(CLASS_BYTES) {
            return self.meter.check();
        }
        Ok(())
    }

    #[inline(always)]
    fn class_end(&self, p: usize) -> Result<usize, Fault> {
        let mut p = p;
        let c = self.p(p);
        p += 1;
        match c {
            b'%' => {
                if self.p(p) == 0 {
                    return Err(pattern_error("malformed pattern (ends with '%')"));
                }
                Ok(p + 1)
            }
            b'[' => {
                if self.p(p) == b'^' {
                    p += 1;
                }
                loop {
                    self.class_byte(p)?;
                    if self.p(p) == 0 {
                        return Err(pattern_error("malformed pattern (missing ']')"));
                    }
                    let c = self.p(p);
                    p += 1;
                    if c == b'%' && self.p(p) != 0 {
                        p += 1;
                    }
                    if self.p(p) == b']' {
                        return Ok(p + 1);
                    }
                }
            }
            _ => Ok(p),
        }
    }

    fn match_bracket_class(&self, c: u8, p: usize, ec: usize) -> Result<bool, Stopped> {
        let mut p = p;
        let mut sig = true;
        if self.p(p + 1) == b'^' {
            sig = false;
            p += 1;
        }
        loop {
            p += 1;
            if p >= ec {
                return Ok(!sig);
            }
            self.class_byte(p)?;
            if self.p(p) == b'%' {
                p += 1;
                if match_class(c, self.p(p)) {
                    return Ok(sig);
                }
            } else if self.p(p + 1) == b'-' && p + 2 < ec {
                p += 2;
                if self.p(p - 2) <= c && c <= self.p(p) {
                    return Ok(sig);
                }
            } else if self.p(p) == c {
                return Ok(sig);
            }
        }
    }

    #[inline(always)]
    fn single_match(&self, c: u8, p: usize, ep: usize) -> Result<bool, Stopped> {
        Ok(match self.p(p) {
            b'.' => true,
            b'%' => match_class(c, self.p(p + 1)),
            b'[' => self.match_bracket_class(c, p, ep - 1)?,
            literal => literal == c,
        })
    }

    fn match_balance(&self, s: usize, p: usize) -> Result<Option<usize>, Fault> {
        if self.p(p) == 0 || self.p(p + 1) == 0 {
            return Err(pattern_error("unbalanced pattern"));
        }
        if self.s(s) != self.p(p) {
            return Ok(None);
        }
        let (open, close) = (self.p(p), self.p(p + 1));
        let mut depth = 1;
        for (index, &c) in self.src.iter().enumerate().skip(s + 1) {
            self.meter.work(1)?;
            if c == close {
                depth -= 1;
                if depth == 0 {
                    return Ok(Some(index + 1));
                }
            } else if c == open {
                depth += 1;
            }
        }
        Ok(None)
    }

    fn max_expand(&mut self, s: usize, p: usize, ep: usize) -> Result<Option<usize>, Fault> {
        let mut i = 0;
        while s + i < self.src.len() && self.single_match(self.src[s + i], p, ep)? {
            self.meter.work(1)?;
            i += 1;
        }
        loop {
            if let Some(end) = self.do_match(s + i, ep + 1)? {
                return Ok(Some(end));
            }
            if i == 0 {
                return Ok(None);
            }
            i -= 1;
        }
    }

    fn min_expand(&mut self, s: usize, p: usize, ep: usize) -> Result<Option<usize>, Fault> {
        let mut s = s;
        loop {
            if let Some(end) = self.do_match(s, ep + 1)? {
                return Ok(Some(end));
            }
            if s < self.src.len() && self.single_match(self.src[s], p, ep)? {
                s += 1;
            } else {
                return Ok(None);
            }
        }
    }

    fn start_capture(&mut self, s: usize, p: usize, what: isize) -> Result<Option<usize>, Fault> {
        let level = self.level;
        if level >= MAX_CAPTURES {
            return Err(pattern_error("too many captures"));
        }
        self.capture[level] = (s, what);
        self.level = level + 1;
        let result = self.do_match(s, p)?;
        if result.is_none() {
            self.level -= 1;
        }
        Ok(result)
    }

    fn end_capture(&mut self, s: usize, p: usize) -> Result<Option<usize>, Fault> {
        let l = self.capture_to_close()?;
        self.capture[l].1 = (s - self.capture[l].0) as isize;
        let result = self.do_match(s, p)?;
        if result.is_none() {
            self.capture[l].1 = UNFINISHED;
        }
        Ok(result)
    }

    fn match_capture(&self, s: usize, l: u8) -> Result<Option<usize>, Fault> {
        let l = self.check_capture(l)?;
        let (init, len) = self.capture[l];
        // A position capture has no text: LuaJIT compares a length that no
        // remainder of the subject can reach.
        let Ok(len) = usize::try_from(len) else {
            return Ok(None);
        };
        if self.src.len() - s < len {
            return Ok(None);
        }
        self.meter.work((len / BYTES_PER_STEP) as u32)?;
        let same = self.src[init..init + len] == self.src[s..s + len];
        Ok(same.then_some(s + len))
    }

    fn do_match(&mut self, s: usize, p: usize) -> Result<Option<usize>, Fault> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(pattern_error("pattern too complex"));
        }
        // Each pass of the loop below consumes pattern, so counting entries
        // (and the scanning loops) bounds the work.
        self.meter.work(1)?;
        let (mut s, mut p) = (s, p);
        let result = loop {
            match self.p(p) {
                b'(' => {
                    break if self.p(p + 1) == b')' {
                        self.start_capture(s, p + 2, POSITION)?
                    } else {
                        self.start_capture(s, p + 1, UNFINISHED)?
                    };
                }
                b')' => break self.end_capture(s, p + 1)?,
                b'%' if self.p(p + 1) == b'b' => match self.match_balance(s, p + 2)? {
                    Some(end) => {
                        s = end;
                        p += 4;
                    }
                    None => break None,
                },
                b'%' if self.p(p + 1) == b'f' => {
                    p += 2;
                    if self.p(p) != b'[' {
                        return Err(pattern_error("missing '[' after '%f' in pattern"));
                    }
                    let ep = self.class_end(p)?;
                    let previous = if s == 0 { 0 } else { self.src[s - 1] };
                    if self.match_bracket_class(previous, p, ep - 1)?
                        || !self.match_bracket_class(self.s(s), p, ep - 1)?
                    {
                        break None;
                    }
                    p = ep;
                }
                b'%' if self.p(p + 1).is_ascii_digit() => {
                    match self.match_capture(s, self.p(p + 1))? {
                        Some(end) => {
                            s = end;
                            p += 2;
                        }
                        None => break None,
                    }
                }
                0 => break Some(s),
                b'$' if self.p(p + 1) == 0 => {
                    break (s == self.src.len()).then_some(s);
                }
                _ => {
                    let ep = self.class_end(p)?;
                    let m = s < self.src.len() && self.single_match(self.src[s], p, ep)?;
                    match self.p(ep) {
                        b'?' => {
                            if m && let Some(end) = self.do_match(s + 1, ep + 1)? {
                                break Some(end);
                            }
                            p = ep + 1;
                        }
                        b'*' => break self.max_expand(s, p, ep)?,
                        b'+' => {
                            break if m {
                                self.max_expand(s + 1, p, ep)?
                            } else {
                                None
                            };
                        }
                        b'-' => break self.min_expand(s, p, ep)?,
                        _ => {
                            if !m {
                                break None;
                            }
                            s += 1;
                            p = ep;
                        }
                    }
                }
            }
        };
        self.depth -= 1;
        Ok(result)
    }

    pub(super) fn capture(&self, i: usize, s: usize, e: usize) -> Result<Capture, Fault> {
        if i >= self.level {
            if i == 0 {
                return Ok(Capture::Text(s, e));
            }
            return Err(pattern_error("invalid capture index"));
        }
        let (init, len) = self.capture[i];
        match len {
            UNFINISHED => Err(pattern_error("unfinished capture")),
            POSITION => Ok(Capture::Position(init + 1)),
            len => Ok(Capture::Text(init, init + len as usize)),
        }
    }
}

/// `match_class`, over LuaJIT's ASCII character classes.
#[inline(always)]
fn match_class(c: u8, class: u8) -> bool {
    if class & 0xc0 == 0x40 {
        let test: Option<fn(&u8) -> bool> = match class | 0x20 {
            b'a' => Some(u8::is_ascii_alphabetic),
            b'c' => Some(u8::is_ascii_control),
            b'd' => Some(u8::is_ascii_digit),
            b'g' => Some(u8::is_ascii_graphic),
            b'l' => Some(u8::is_ascii_lowercase),
            b'p' => Some(u8::is_ascii_punctuation),
            b's' => Some(|c: &u8| matches!(c, b' ' | b'\t'..=b'\r')),
            b'u' => Some(u8::is_ascii_uppercase),
            b'w' => Some(u8::is_ascii_alphanumeric),
            b'x' => Some(u8::is_ascii_hexdigit),
            _ => None,
        };
        if let Some(test) = test {
            return test(&c) == (class & 0x20 != 0);
        }
        if class == b'z' {
            return c == 0;
        }
        if class == b'Z' {
            return c != 0;
        }
    }
    class == c
}
