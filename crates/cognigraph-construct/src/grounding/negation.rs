//! Negation cues, clause boundaries and case-folded offset mapping for affirmation checks.

pub(super) const NEGATION_CUES: &[&str] = &[
    "not",
    "no",
    "never",
    "none",
    "nor",
    "false",
    "untrue",
    "without",
    "denied",
    "denies",
    "deny",
    "retracted",
    "withdrawn",
    "cannot",
];

pub(super) const CLAUSE_BOUNDARIES: &[char] = &['.', ';', '!', '?', ',', ':'];

/// Byte offset (in the CASEFOLDED text) of the first occurrence of
/// `phrase_cf` that is not negated within its clause (`negated_at` from
/// [`clause_negation_index`]) and satisfies `accept` (the sentence-scoped
/// endpoint gate) — the occurrence that licenses grounding. A later
/// occurrence in a satisfying sentence still grounds when an earlier one
/// fails the gate, mirroring how negation lookback is per-occurrence.
/// `map_cf_offset` translates it back to the original text for provenance.
pub(super) fn affirming_offset_where_indexed(
    text_cf: &str,
    phrase_cf: &str,
    negated_at: &[bool],
    accept: impl Fn(usize) -> bool,
) -> Option<usize> {
    if phrase_cf.is_empty() {
        return None;
    }
    let mut start = 0;
    while let Some(offset) = text_cf[start..].find(phrase_cf) {
        let idx = start + offset;
        if !negated_at.get(idx).copied().unwrap_or(true) && accept(idx) {
            return Some(idx);
        }
        // Advance one character (respecting UTF-8 boundaries).
        start = idx + text_cf[idx..].chars().next().map_or(1, char::len_utf8);
        if start >= text_cf.len() {
            break;
        }
    }
    None
}

/// Map a byte offset in `text.to_lowercase()` back to a byte offset in
/// `text`. Casefolding can change byte lengths (ß → ss, İ → i̇), so the
/// two coordinate systems diverge on non-ASCII text; this walks both in
/// lockstep. An offset falling INSIDE one character's folded expansion
/// resolves to that character's start. Offsets past the end clamp to
/// `text.len()`.
pub(super) fn map_cf_offset(text: &str, cf_offset: usize) -> usize {
    let mut folded = 0usize;
    for (original, c) in text.char_indices() {
        if folded >= cf_offset {
            return original;
        }
        folded += c.to_lowercase().map(char::len_utf8).sum::<usize>();
        if folded > cf_offset {
            return original; // inside this char's folded expansion
        }
    }
    text.len()
}

/// Which folded offsets begin one original character's folded expansion (and
/// the folded end), or `None` for ASCII text, where every offset does. An
/// offset inside an expansion (U+0130 folds to `i` and a combining dot) has
/// no position in the original text: a match that starts or ends there
/// would map to a span that does not slice to the trigger.
pub(super) fn fold_boundaries(text: &str) -> Option<Vec<bool>> {
    if text.is_ascii() {
        return None;
    }
    let folded_len = |c: char| c.to_lowercase().map(char::len_utf8).sum::<usize>();
    let mut marks = vec![false; text.chars().map(folded_len).sum::<usize>() + 1];
    let mut folded = 0usize;
    for c in text.chars() {
        marks[folded] = true;
        folded += folded_len(c);
    }
    marks[folded] = true;
    Some(marks)
}

pub(super) fn token_is_negation(token: &str) -> bool {
    !token.is_empty() && (NEGATION_CUES.contains(&token) || token.ends_with("n't"))
}

/// Apostrophes that join a contraction under [`super::GroundingRevision::V3`].
const TYPOGRAPHIC_APOSTROPHES: [char; 2] = ['\u{2019}', '\u{02BC}'];

/// A cue under [`super::GroundingRevision::V3`]: every earlier cue, `neither`,
/// and a contraction written with a typographic apostrophe.
fn token_is_negation_v3(token: &str) -> bool {
    token_is_negation(token)
        || token == "neither"
        || token.ends_with("n\u{2019}t")
        || token.ends_with("n\u{02BC}t")
}

/// The prefix that negates only the word it starts under
/// [`super::GroundingRevision::V3`]: `non-exclusive`, `nonexclusive`.
const WORD_NEGATING_PREFIX: &str = "non";

/// Whether each UTF-8 byte boundary has a negation cue earlier in its current
/// clause. This exactly preserves the prefix semantics of `negated_before`
/// while replacing repeated reverse clause scans with one linear chunk pass.
///
/// Under [`super::GroundingRevision::V2`] and later a line break that follows
/// another line break with only whitespace between them (a blank line) is
/// also a boundary. Under [`super::GroundingRevision::V3`] a typographic
/// apostrophe joins a contraction, `neither` is a cue, and `non` negates the
/// word it prefixes (joined or after a hyphen) but not the rest of the clause.
pub(super) fn clause_negation_index(
    text_cf: &str,
    revision: super::GroundingRevision,
) -> Vec<bool> {
    #[cfg(test)]
    super::cost::NEGATION_INDEXES.with(|n| n.set(n.get() + 1));
    let blank_line_ends_clause = revision != super::GroundingRevision::V1;
    let negation_forms = matches!(
        revision,
        super::GroundingRevision::V3 | super::GroundingRevision::V4
    );
    let is_cue = |token: &str| {
        if negation_forms {
            token_is_negation_v3(token)
        } else {
            token_is_negation(token)
        }
    };
    let in_token = |character: char| {
        character.is_ascii_alphanumeric()
            || character == '\''
            || (negation_forms && TYPOGRAPHIC_APOSTROPHES.contains(&character))
    };
    // Within a token, the letters after a joined `non` prefix are negated.
    let negated_inside = |token_so_far: &str| {
        is_cue(token_so_far) || (negation_forms && token_so_far == WORD_NEGATING_PREFIX)
    };
    let mut negated_at = vec![false; text_cf.len() + 1];
    let mut completed_negation = false;
    let mut token_start = None;
    // A `non-` prefix was seen: the next word is negated until it ends.
    let mut negated_word = false;
    let mut negated_word_started = false;
    // A line break has been seen and only whitespace has followed it.
    let mut open_line_break = false;
    for (index, character) in text_cf.char_indices() {
        let partial_negation = token_start
            .map(|start| negated_inside(&text_cf[start..index]))
            .unwrap_or(false);
        negated_at[index] = completed_negation || partial_negation || negated_word;

        let blank_line = blank_line_ends_clause && character == '\n' && open_line_break;
        if character == '\n' {
            open_line_break = true;
        } else if !character.is_whitespace() {
            open_line_break = false;
        }
        if blank_line || CLAUSE_BOUNDARIES.contains(&character) {
            completed_negation = false;
            token_start = None;
            negated_word = false;
        } else if in_token(character) {
            if token_start.is_none() && negated_word {
                negated_word_started = true;
            }
            token_start.get_or_insert(index);
        } else if let Some(start) = token_start.take() {
            let token = &text_cf[start..index];
            if negated_word_started {
                negated_word = false;
                negated_word_started = false;
            }
            if is_cue(token) {
                completed_negation = true;
            } else if negation_forms && token == WORD_NEGATING_PREFIX && character == '-' {
                negated_word = true;
            }
        }
    }
    let partial_negation = token_start
        .map(|start| negated_inside(&text_cf[start..]))
        .unwrap_or(false);
    negated_at[text_cf.len()] = completed_negation || partial_negation || negated_word;
    negated_at
}
