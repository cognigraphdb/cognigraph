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

pub(super) fn sentence_gate_accepts(
    text_cf: &str,
    required: &[&[String]],
    sentence_ranges: &[(usize, usize)],
    cache: &RefCell<HashMap<usize, bool>>,
    cf_start: usize,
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
    let accepted = required.iter().all(|surfaces| {
        surfaces
            .iter()
            .any(|surface| text_cf[start..end].contains(surface))
    });
    cache.borrow_mut().insert(sentence_index, accepted);
    accepted
}
