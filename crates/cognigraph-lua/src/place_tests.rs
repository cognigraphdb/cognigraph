//! How a place in a Lua value is written.

use super::*;

#[test]
fn a_name_is_written_as_lua_writes_it() {
    assert_eq!(name("color"), ".color");
    assert_eq!(name("_key2"), "._key2");
    assert_eq!(name("first name"), r#"["first name"]"#);
    assert_eq!(name("2nd"), r#"["2nd"]"#);
    assert_eq!(name(""), r#"[""]"#);
    assert_eq!(name("prénom"), r#"["prénom"]"#);
    assert_eq!(name("a\n\"b"), r#"["a\n\"b"]"#);
}

#[test]
fn a_long_name_is_cut_at_a_character() {
    assert_eq!(name(&"k".repeat(40)), format!(".{}", "k".repeat(40)));
    assert_eq!(name(&"k".repeat(41)), format!(".{}…", "k".repeat(40)));
    assert_eq!(name(&"é".repeat(41)), format!("[\"{}…\"]", "é".repeat(40)));
}

#[test]
fn steps_are_written_from_the_outside_in_and_a_deep_place_is_cut() {
    let steps = [index(2), name("list")];
    assert_eq!(
        describe("doc", &steps, "is wrong"),
        "`doc.list[2]` is wrong"
    );
    assert_eq!(describe("doc", &[], "is wrong"), "`doc` is wrong");
    let twelve: Vec<String> = (1..=12).rev().map(index).collect();
    assert!(describe("t", &twelve, "x").ends_with("[12]` x"));
    let thirteen: Vec<String> = (1..=13).rev().map(index).collect();
    assert!(describe("t", &thirteen, "x").ends_with("[12]…` x"));
}
