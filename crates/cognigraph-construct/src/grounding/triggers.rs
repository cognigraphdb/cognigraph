//! Trigger expansion over entity surfaces, authored placeholders and the sentence gate.

use std::cell::RefCell;

use super::*;

/// Every expansion of a template trigger's `{source}`/`{target}`
/// placeholders against the endpoints' surfaces as written (`surfaces`, by
/// entity name), source surfaces outer and target surfaces inner, each with
/// its folded form. The expansion is what matches and what is recorded as
/// the grounded trigger, so provenance stays verbatim. An endpoint without
/// surfaces gives no expansion.
pub(super) fn template_expansions(
    phrase: &str,
    rule: &RelationRule,
    surfaces: &HashMap<&str, Vec<&str>>,
) -> Vec<(String, String)> {
    let options = |needed: bool, entity: &str| -> Vec<Option<&str>> {
        if needed {
            surfaces
                .get(entity)
                .into_iter()
                .flatten()
                .copied()
                .map(Some)
                .collect()
        } else {
            vec![None]
        }
    };
    let source_options = options(phrase.contains("{source}"), rule.source.as_str());
    let target_options = options(phrase.contains("{target}"), rule.target.as_str());
    let mut expansions = Vec::with_capacity(source_options.len() * target_options.len());
    for source in &source_options {
        for target in &target_options {
            let expanded = substitute_authored_placeholders(phrase, *source, *target);
            let folded = expanded.to_lowercase();
            expansions.push((expanded, folded));
        }
    }
    expansions
}

/// Substitute placeholders found in the authored trigger exactly once.
///
/// Surface text is always literal: a `{target}` token inside a source alias is
/// not interpreted during the target substitution pass. Besides preventing
/// surprising matches, this keeps expansion work proportional to the authored
/// template and selected surfaces.
pub(super) fn substitute_authored_placeholders(
    phrase: &str,
    source: Option<&str>,
    target: Option<&str>,
) -> String {
    let mut expanded = String::with_capacity(phrase.len());
    let mut cursor = 0;
    while cursor < phrase.len() {
        let remaining = &phrase[cursor..];
        if remaining.starts_with("{source}") {
            expanded.push_str(source.unwrap_or("{source}"));
            cursor += "{source}".len();
        } else if remaining.starts_with("{target}") {
            expanded.push_str(target.unwrap_or("{target}"));
            cursor += "{target}".len();
        } else {
            let character = remaining
                .chars()
                .next()
                .expect("cursor is before the end of the trigger");
            expanded.push(character);
            cursor += character.len_utf8();
        }
    }
    expanded
}

/// Whether `text[start..end]` has no Unicode word character directly before
/// or after it (alphabetic, mark, decimal digit, connector punctuation or join
/// control): the directed endpoint rule. Punctuation such as an apostrophe or
/// a hyphen separates words.
pub(super) fn is_word_bounded(text: &str, start: usize, end: usize) -> bool {
    starts_word(text, start) && ends_word(text, end)
}

/// No word character directly before byte offset `at`.
pub(super) fn starts_word(text: &str, at: usize) -> bool {
    !text[..at]
        .chars()
        .next_back()
        .is_some_and(regex_syntax::is_word_character)
}

/// No word character at byte offset `at`.
pub(super) fn ends_word(text: &str, at: usize) -> bool {
    !text[at..]
        .chars()
        .next()
        .is_some_and(regex_syntax::is_word_character)
}

/// Whether `needle` occurs in `haystack` at word boundaries. An occurrence
/// inside a longer word does not hide a later complete one.
pub(crate) fn contains_word_bounded(haystack: &str, needle: &str) -> bool {
    find_word_bounded(haystack, needle, 0).is_some()
}

/// Byte offset of the first occurrence of `needle` at word boundaries in
/// `haystack`, searching from byte offset `from` (a char boundary). The
/// boundaries are judged on the whole haystack, so the character before
/// `from` still counts.
pub(crate) fn find_word_bounded(haystack: &str, needle: &str, mut from: usize) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    while let Some(offset) = haystack[from..].find(needle) {
        let start = from + offset;
        if is_word_bounded(haystack, start, start + needle.len()) {
            return Some(start);
        }
        // The occurrence starts at a char boundary inside the haystack.
        from = start + haystack[start..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// Under `word_bounded` (grounding revision 4) a required surface counts only
/// at word boundaries inside the sentence.
pub(super) fn sentence_gate_accepts(
    text_cf: &str,
    required: &[&[String]],
    sentence_ranges: &[(usize, usize)],
    cache: &RefCell<HashMap<usize, bool>>,
    cf_start: usize,
    word_bounded: bool,
) -> bool {
    if required.is_empty() {
        return true;
    }
    let sentence_index = sentence_ranges.partition_point(|(_, end)| *end <= cf_start);
    let Some(&(start, end)) = sentence_ranges.get(sentence_index) else {
        return false;
    };
    if cf_start < start {
        return false;
    }
    if let Some(accepted) = cache.borrow().get(&sentence_index).copied() {
        return accepted;
    }
    let sentence = &text_cf[start..end];
    let accepted = required.iter().all(|surfaces| {
        surfaces.iter().any(|surface| {
            if word_bounded {
                contains_word_bounded(sentence, surface)
            } else {
                sentence.contains(surface.as_str())
            }
        })
    });
    cache.borrow_mut().insert(sentence_index, accepted);
    accepted
}
