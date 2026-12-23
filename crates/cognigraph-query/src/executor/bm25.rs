//! BM25 over the rows of an in-memory collection, for `TEXT_SEARCH`. It
//! follows the native index step by step, so both engines find the same rows
//! with the same scores: the same terms, the same statistics (a row counts
//! when it holds text in any searched field), 32-bit arithmetic, and field
//! lengths rounded down the way the index stores them.

use cognigraph_core::scoring::score_descending;
use cognigraph_core::text::text_query_terms;
use serde_json::Value;

const K1: f32 = 1.2;
const B: f32 = 0.75;
/// The index leaves out a word of this many bytes or more.
const LONGEST_WORD: usize = 40;

/// The best `limit` rows for `query`, as `(score, position in rows)`, best
/// first and equal scores in key order.
pub(super) fn search(
    rows: &[Value],
    query: &str,
    fields: &[String],
    limit: usize,
) -> Vec<(f64, usize)> {
    let terms = text_query_terms(query);
    if terms.is_empty() {
        return Vec::new();
    }
    let indexed: Vec<usize> = (0..rows.len())
        .filter(|&row| fields.iter().any(|field| text(&rows[row], field).is_some()))
        .collect();
    let mut scores = vec![0.0f32; indexed.len()];
    let mut matched = vec![false; indexed.len()];
    for field in fields {
        // Per row: the field's length in words and how often each term is in it.
        let counted: Vec<(u64, Vec<u32>)> = indexed
            .iter()
            .map(|&row| count(text(&rows[row], field).unwrap_or_default(), &terms))
            .collect();
        let words: u64 = counted.iter().map(|(length, _)| length).sum();
        let average = words as f32 / indexed.len() as f32;
        for term in 0..terms.len() {
            let holding = counted.iter().filter(|(_, found)| found[term] > 0).count();
            let weight = inverse_document_frequency(holding, indexed.len()) * (1.0 + K1);
            for (at, (length, found)) in counted.iter().enumerate() {
                if found[term] == 0 {
                    continue;
                }
                let frequency = found[term] as f32;
                let norm = K1 * (1.0 - B + B * stored_length(*length) as f32 / average);
                scores[at] += weight * (frequency / (frequency + norm));
                matched[at] = true;
            }
        }
    }
    let mut hits: Vec<(f64, usize)> = (0..indexed.len())
        .filter(|&at| matched[at])
        .map(|at| (f64::from(scores[at]), indexed[at]))
        .collect();
    let key = |row: usize| rows[row].get("_key").and_then(Value::as_str);
    hits.sort_by(|a, b| score_descending(a.0, b.0).then_with(|| key(a.1).cmp(&key(b.1))));
    hits.truncate(limit);
    hits
}

fn text<'a>(row: &'a Value, field: &str) -> Option<&'a str> {
    row.get(field)?.as_str()
}

/// The number of indexed words in `text` and the occurrences of each term.
fn count(text: &str, terms: &[String]) -> (u64, Vec<u32>) {
    let mut found = vec![0u32; terms.len()];
    let mut length = 0u64;
    for word in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty() && word.len() < LONGEST_WORD)
    {
        length += 1;
        // Letter by letter, as the index does: `str::to_lowercase` would
        // write a final Greek sigma differently.
        let word: String = word.chars().flat_map(char::to_lowercase).collect();
        for (term, found) in terms.iter().zip(&mut found) {
            *found += u32::from(*term == word);
        }
    }
    (length, found)
}

fn inverse_document_frequency(holding: usize, rows: usize) -> f32 {
    let holding = holding as f32;
    (1.0 + (rows as f32 - holding + 0.5) / (holding + 0.5)).ln()
}

/// The length the index keeps for a field of `words` words. It has one byte
/// for it: exact up to 40, then steps of 2, 4, 8 and so on, eight of each,
/// rounded down.
fn stored_length(words: u64) -> u64 {
    let (mut from, mut step) = (40u64, 2u64);
    if words <= from {
        return words;
    }
    while words >= from + 8 * step {
        from += 8 * step;
        step *= 2;
    }
    from + (words - from) / step * step
}

#[cfg(test)]
#[path = "bm25_tests.rs"]
mod tests;
