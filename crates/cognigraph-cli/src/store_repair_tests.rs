use super::escaped;

#[test]
fn ordinary_names_are_written_as_they_are() {
    for name in ["", "items", "a b", "é ü 名前 🙂", "a/b", "quote\"'", "{}[]"] {
        assert_eq!(escaped(name, false), name);
    }
    assert_eq!(escaped("items", true), "items");
}

#[test]
fn separators_and_the_escape_character_are_escaped() {
    assert_eq!(escaped("\\", false), "\\\\");
    assert_eq!(escaped("\t", false), "\\t");
    assert_eq!(escaped("\n", false), "\\n");
    assert_eq!(escaped("\r", false), "\\r");
    assert_eq!(escaped("a\\tb", false), "a\\\\tb");
    assert_eq!(escaped("x\ty\nz\r\\", false), "x\\ty\\nz\\r\\\\");
}

#[test]
fn a_slash_is_escaped_only_where_it_separates() {
    assert_eq!(escaped("a/b", false), "a/b");
    assert_eq!(escaped("a/b", true), "a\\/b");
    assert_eq!(escaped("/\t/", true), "\\/\\t\\/");
}

#[test]
fn other_control_characters_and_line_separators_are_escaped_by_code_point() {
    assert_eq!(escaped("\u{0}", false), "\\u{0}");
    assert_eq!(escaped("\u{1}\u{1f}", false), "\\u{1}\\u{1f}");
    assert_eq!(escaped("\u{b}\u{c}", false), "\\u{b}\\u{c}");
    assert_eq!(escaped("\u{7f}", false), "\\u{7f}");
    assert_eq!(escaped("\u{85}\u{9f}", false), "\\u{85}\\u{9f}");
    assert_eq!(escaped("a\u{2028}b\u{2029}", false), "a\\u{2028}b\\u{2029}");
    // The characters around those ranges are written as they are.
    assert_eq!(
        escaped(" ~\u{a0}\u{2027}\u{202a}", false),
        " ~\u{a0}\u{2027}\u{202a}"
    );
}
