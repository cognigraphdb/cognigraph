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
fn an_exact_integer_keeps_its_digits_as_text_and_as_json() {
    for (value, digits) in [
        (json!(-9_007_199_254_740_993_i64), "-9007199254740993"),
        (json!(u64::MAX), "18446744073709551615"),
    ] {
        let exact = ExactInteger::of(&number(value)).unwrap();
        assert_eq!(exact.to_string(), digits);
        assert_eq!(exact.number().to_string(), digits);
    }
}

#[test]
fn a_whole_number_is_a_float_only_where_one_was() {
    let written = |value: serde_json::Value, was| whole(number(value), was).to_string();
    assert_eq!(written(json!(3), false), "3");
    assert_eq!(written(json!(3), true), "3.0");
    assert_eq!(written(json!(-3), true), "-3.0");
}

#[test]
fn only_an_integer_without_a_double_is_an_opaque_value() {
    let lua = Lua::new();
    let of = |value| to_lua(&lua, &number(value)).unwrap();
    assert!(matches!(
        of(json!(9_007_199_254_740_993_u64)),
        LuaValue::UserData(_)
    ));
    assert_eq!(of(json!(7)), LuaValue::Integer(7));
    assert_eq!(of(json!(-7)), LuaValue::Integer(-7));
    assert_eq!(of(json!(0.5)), LuaValue::Number(0.5));
    assert_eq!(of(json!(1.0e300)), LuaValue::Number(1.0e300));
}
