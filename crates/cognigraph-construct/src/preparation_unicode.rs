//! Unicode 17.0.0 preparation semantics on Unicode 18.0.0 character tables.
//!
//! Preparer version 1 freezes Unicode 17.0.0 for NFC normalization and
//! whitespace classification. The linked tables (`unicode-normalization` and
//! the standard library's `char`) are Unicode 18.0.0. An exhaustive comparison
//! of every Unicode scalar value under both generations (CG-194) found that
//! White_Space, control classification, and single-character NFC and NFD
//! mappings are identical. The only difference used by preparation is the
//! canonical combining class of [`UNICODE_17_DIVERGENT`]: 34 combining marks
//! unassigned in Unicode 17.0.0 (class 0 there) that Unicode 18.0.0 assigns a
//! non-zero class. With no new canonical decomposition there is no new
//! composition, so text without these code points normalizes, validates and
//! classifies identically under both generations. Preparer version 1 rejects
//! them, which keeps every accepted output byte-identical to Unicode 17.0.0.

/// Unicode generation of the linked character tables.
pub const PREPARATION_TABLES_UNICODE_VERSION: (u8, u8, u8) = (18, 0, 0);

// Refuse to compile if either table source moves again: the divergent set
// below is only proven for the 17.0.0 → 18.0.0 step.
const _: () = {
    assert!(
        unicode_normalization::UNICODE_VERSION.0 == PREPARATION_TABLES_UNICODE_VERSION.0
            && unicode_normalization::UNICODE_VERSION.1 == PREPARATION_TABLES_UNICODE_VERSION.1
            && unicode_normalization::UNICODE_VERSION.2 == PREPARATION_TABLES_UNICODE_VERSION.2,
        "M23 normalization tables must be Unicode 18.0.0 (see CG-194)"
    );
    assert!(
        char::UNICODE_VERSION.0 == PREPARATION_TABLES_UNICODE_VERSION.0
            && char::UNICODE_VERSION.1 == PREPARATION_TABLES_UNICODE_VERSION.1
            && char::UNICODE_VERSION.2 == PREPARATION_TABLES_UNICODE_VERSION.2,
        "M23 whitespace tables must be Unicode 18.0.0 (see CG-194)"
    );
};

/// Code points whose canonical combining class is 0 in Unicode 17.0.0 and
/// non-zero in Unicode 18.0.0, sorted ascending.
pub const UNICODE_17_DIVERGENT: [char; 34] = [
    '\u{5C8}',
    '\u{5C9}',
    '\u{1ADE}',
    '\u{1ADF}',
    '\u{1AEC}',
    '\u{1AED}',
    '\u{1AEE}',
    '\u{1AEF}',
    '\u{1AF0}',
    '\u{10ECB}',
    '\u{10ECC}',
    '\u{10ECD}',
    '\u{10ECE}',
    '\u{10ECF}',
    '\u{10EF0}',
    '\u{10EF1}',
    '\u{10EF2}',
    '\u{10EF3}',
    '\u{10EF4}',
    '\u{10EF5}',
    '\u{10EF6}',
    '\u{10EF7}',
    '\u{10EF8}',
    '\u{10EF9}',
    '\u{1D127}',
    '\u{1D128}',
    '\u{1D250}',
    '\u{1D251}',
    '\u{1D252}',
    '\u{1D25B}',
    '\u{1D25C}',
    '\u{1D25F}',
    '\u{1D280}',
    '\u{1D281}',
];

/// The first code point whose Unicode 18.0.0 behaviour differs from 17.0.0.
pub(crate) fn first_divergent(value: &str) -> Option<char> {
    value
        .chars()
        .find(|character| UNICODE_17_DIVERGENT.binary_search(character).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_normalization::char::canonical_combining_class;

    #[test]
    fn divergent_set_is_sorted_and_every_member_is_a_combining_mark_now() {
        assert!(
            UNICODE_17_DIVERGENT
                .windows(2)
                .all(|pair| pair[0] < pair[1])
        );
        assert!(
            UNICODE_17_DIVERGENT
                .iter()
                .all(|character| canonical_combining_class(*character) != 0)
        );
        assert_eq!(
            first_divergent("plain text \u{5C9}\u{5C8}"),
            Some('\u{5C9}')
        );
        assert_eq!(first_divergent("Caf\u{e9} \u{5C7}"), None);
    }
}
