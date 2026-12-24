use super::stored_length;

/// Steps of the native index's length table. The parity tests in the Native
/// crate compare the scores themselves.
#[test]
fn a_length_is_exact_to_40_words_and_then_rounded_down() {
    for (words, stored) in [
        (0, 0),
        (1, 1),
        (40, 40),
        (41, 40),
        (42, 42),
        (55, 54),
        (56, 56),
        (59, 56),
        (60, 60),
        (87, 84),
        (88, 88),
        (151, 144),
        (152, 152),
        (280, 280),
        (311, 280),
        (536, 536),
        (1_048, 1_048),
        (1_175, 1_048),
        (1_176, 1_176),
        (65_559, 61_464),
        (65_560, 65_560),
    ] {
        assert_eq!(stored_length(words), stored, "{words}");
    }
}
