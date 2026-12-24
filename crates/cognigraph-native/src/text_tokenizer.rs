//! Reads a document's words for the text index with the rule its queries are
//! read by, [`TextWords`].

use cognigraph_core::text::{LONGEST_TEXT_WORD, TextWords};
use tantivy::tokenizer::{Token, TokenStream, Tokenizer};

/// The name under which a text index records how it read its words. It is part
/// of the saved schema, so a saved index with another name is rebuilt: give it
/// a new number whenever [`TextWords`] or [`LONGEST_TEXT_WORD`] changes.
pub(crate) const WORDS: &str = "cognigraph_words_1";

#[derive(Clone, Default)]
pub(crate) struct WordTokenizer {
    token: Token,
}

pub(crate) struct WordStream<'a> {
    words: TextWords<'a>,
    token: &'a mut Token,
}

impl Tokenizer for WordTokenizer {
    type TokenStream<'a> = WordStream<'a>;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> WordStream<'a> {
        self.token.reset();
        WordStream {
            words: TextWords::new(text),
            token: &mut self.token,
        }
    }
}

impl TokenStream for WordStream<'_> {
    fn advance(&mut self) -> bool {
        while let Some(place) = self.words.read(&mut self.token.text) {
            self.token.position = self.token.position.wrapping_add(1);
            if self.token.text.len() < LONGEST_TEXT_WORD {
                self.token.offset_from = place.start;
                self.token.offset_to = place.end;
                return true;
            }
        }
        false
    }

    fn token(&self) -> &Token {
        self.token
    }

    fn token_mut(&mut self) -> &mut Token {
        self.token
    }
}
