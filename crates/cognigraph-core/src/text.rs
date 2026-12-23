//! What a full-text search accepts and how it reads words: one rule for
//! documents and queries, in the native index and in CGQL's in-memory engine.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

use crate::error::{CogniGraphError, Result};

/// The native index's own field holding each document's place in key order.
pub const TEXT_KEY_RANK_FIELD: &str = "_key_rank";

/// Refuse field names a text index cannot hold: an empty name, one that
/// starts with `-`, one the index uses itself, and a name given twice.
pub fn validate_text_search_fields(fields: &[String]) -> Result<()> {
    let mut seen = HashSet::new();
    for field in fields {
        if field.is_empty() || field.starts_with('-') {
            return Err(CogniGraphError::ValidationError(format!(
                "text search field `{field}` must not be empty or start with `-`"
            )));
        }
        if field == "_key" || field == TEXT_KEY_RANK_FIELD || !seen.insert(field) {
            return Err(CogniGraphError::ValidationError(format!(
                "text search field `{field}` is reserved or duplicated"
            )));
        }
    }
    Ok(())
}

/// A word of this many bytes or more, as [`TextWords`] gives it, is not
/// indexed.
pub const LONGEST_TEXT_WORD: usize = 40;

/// The words of a text: its runs of letters and digits, without their case.
///
/// Every letter gives one letter, whatever stands beside it, so a word reads
/// the same in any case. Lower-casing a whole string does not have that
/// property: it writes a sigma by its place in the word and `İ` as an `i` and
/// a combining dot, which is no letter.
pub struct TextWords<'a> {
    text: &'a str,
    at: usize,
    letters: &'static [char],
}

impl<'a> TextWords<'a> {
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            at: 0,
            letters: &LETTERS,
        }
    }

    /// Put the next word into `word` and return its place in the text.
    pub fn read(&mut self, word: &mut String) -> Option<Range<usize>> {
        word.clear();
        let from = self.at;
        self.at = self.text.len();
        let mut start = None;
        let mut before = None;
        for (at, character) in self.text[from..].char_indices() {
            if let Some(letter) = self.letter(character) {
                start.get_or_insert(from + at);
                word.push(letter);
            } else if start.is_some()
                && !(character == DOT_ABOVE && matches!(before, Some('i' | 'I')))
            {
                self.at = from + at;
                break;
            }
            before = Some(character);
        }
        start.map(|start| start..self.at)
    }

    fn letter(&self, character: char) -> Option<char> {
        match self.letters.get(character as usize) {
            Some(&NO_LETTER) => None,
            Some(&letter) => Some(letter),
            None => without_case(character),
        }
    }
}

/// The lower case of `İ` is an `i` followed by this mark, which is then part
/// of the letter.
const DOT_ABOVE: char = '\u{307}';

const NO_LETTER: char = '\0';

/// [`without_case`] of the characters up to U+FFFF, which are nearly all that
/// texts use. Working it out per letter takes several searches through the
/// Unicode tables and doubled the time to index a Greek text.
static LETTERS: LazyLock<Vec<char>> = LazyLock::new(|| {
    (0..=0xFFFF)
        .map(|code| char::from_u32(code).and_then(without_case))
        .map(|letter| letter.unwrap_or(NO_LETTER))
        .collect()
});

/// The same letter for all letters that share an upper case: `Σ`, `σ` and
/// `ς`, or `I`, `i` and `ı`. One whose upper case is several letters (`ß`)
/// stands for itself. None for a character that is no letter or digit.
fn without_case(character: char) -> Option<char> {
    if !character.is_alphanumeric() {
        return None;
    }
    let mut upper = character.to_uppercase();
    let upper = match (upper.next(), upper.next()) {
        (Some(single), None) => single,
        _ => character,
    };
    // Only `İ` has a lower case of two characters: `i` and the dot.
    upper.to_lowercase().next()
}

/// The query's terms: its words, every occurrence kept.
pub fn text_query_terms(query: &str) -> Vec<String> {
    let mut words = TextWords::new(query);
    let mut word = String::new();
    std::iter::from_fn(|| words.read(&mut word).map(|_| word.clone())).collect()
}

#[cfg(test)]
#[path = "text_tests.rs"]
mod tests;
