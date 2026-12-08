//! The boundary of exact integers and of whole-valued floats.

use serde_json::{Number, json};

use super::*;

fn number(value: serde_json::Value) -> Number {
    match value {
        serde_json::Value::Number(number) => number,
        other => panic!("not a number: {other}"),
    }
}

#[test]
fn integers_up_to_two_to_the_53_have_a_double() {
    for value in [
        json!(0),
        json!(9_007_199_254_740_992_u64),
        json!(-9_007_199_254_740_992_i64),
    ] {
        assert_eq!(ExactInteger::of(&number(value.clone())), None, "{value}");
    }
}

#[test]
fn integers_beyond_two_to_the_53_are_exact_values() {
    assert_eq!(
        ExactInteger::of(&number(json!(9_007_199_254_740_993_u64))),
        Some(ExactInteger::Unsigned(9_007_199_254_740_993))
    );
    assert_eq!(
        ExactInteger::of(&number(json!(-9_007_199_254_740_993_i64))),
        Some(ExactInteger::Signed(-9_007_199_254_740_993))
    );
    assert_eq!(
        ExactInteger::of(&number(json!(i64::MIN))),
        Some(ExactInteger::Signed(i64::MIN))
    );
    assert_eq!(
        ExactInteger::of(&number(json!(u64::MAX))),
        Some(ExactInteger::Unsigned(u64::MAX))
    );
    assert_eq!(ExactInteger::of(&number(json!(1.0e300))), None);
}

#[test]
fn whole_floats_are_floats_with_no_fraction() {
    assert!(is_whole_float(&number(json!(1.0))));
    assert!(is_whole_float(&number(json!(-0.0))));
    assert!(is_whole_float(&number(json!(1.0e300))));
    assert!(!is_whole_float(&number(json!(1))));
    assert!(!is_whole_float(&number(json!(0.5))));
}

#[test]
fn an_exact_integer_prints_and_serializes_its_digits() {
    let value = ExactInteger::Signed(-9_007_199_254_740_993);
    assert_eq!(value.to_string(), "-9007199254740993");
    assert_eq!(serde_json::to_string(&value).unwrap(), "-9007199254740993");
    let value = ExactInteger::Unsigned(u64::MAX);
    assert_eq!(
        serde_json::to_string(&value).unwrap(),
        "18446744073709551615"
    );
}

#[test]
fn a_bare_exact_integer_crosses_both_ways() {
    let lua = Lua::new();
    let value = to_lua(&lua, &json!(9_007_199_254_740_993_u64)).unwrap();
    assert!(matches!(value, LuaValue::UserData(_)), "{value:?}");
    let back: serde_json::Value = from_lua(&lua, value).unwrap();
    assert_eq!(back.to_string(), "9007199254740993");
    let small = to_lua(&lua, &json!(7)).unwrap();
    assert!(!matches!(small, LuaValue::UserData(_)));
}

#[test]
fn whole_float_records_go_with_their_tables() {
    let lua = Lua::new();
    let value = to_lua(&lua, &json!({"one": 1.0, "half": 0.5})).unwrap();
    let floats = whole_floats(&lua).unwrap();
    assert_eq!(floats.pairs::<LuaValue, LuaValue>().count(), 1);
    drop(value);
    lua.gc_collect().unwrap();
    lua.gc_collect().unwrap();
    assert_eq!(floats.pairs::<LuaValue, LuaValue>().count(), 0);
}
