//! Both conversions on their own, and the records kept beside the tables.

use serde_json::json;

use super::*;

fn back(lua: &Lua, value: &LuaValue) -> Value {
    read(lua, &LuaExecutionControl::default(), "", "value", value).unwrap()
}

#[test]
fn json_comes_back_as_it_went() {
    let lua = Lua::new();
    for json in [
        json!(null),
        json!(9_007_199_254_740_993_u64),
        json!([1, 1.0, 0.5, -0.0, 1.0e300, i64::MIN, u64::MAX, 2.5e-300]),
        json!({"a": {}, "b": [], "c": [{}, [], null], "d": {"e": {"1": 1.0}}, "": "é"}),
        json!([[[[]]], [[{}]]]),
    ] {
        let value = to_lua(&lua, &LuaExecutionControl::default(), &json).unwrap();
        assert_eq!(back(&lua, &value).to_string(), json.to_string());
    }
}

/// The records would otherwise grow with every document a script reads.
#[test]
fn records_go_with_their_tables() {
    let lua = Lua::new();
    let value = to_lua(
        &lua,
        &LuaExecutionControl::default(),
        &json!({"one": 1.0, "half": 0.5, "in": {}, "l": [0.5]}),
    )
    .unwrap();
    let count = |name| {
        let records = numbers::weak_keyed(&lua, name).unwrap();
        records.pairs::<LuaValue, LuaValue>().count()
    };
    assert_eq!((count(OBJECTS), count("cognigraph.whole_floats")), (2, 1));
    drop(value);
    lua.gc_collect().unwrap();
    lua.gc_collect().unwrap();
    assert_eq!((count(OBJECTS), count("cognigraph.whole_floats")), (0, 0));
}

#[test]
fn a_nested_table_is_read_to_128_levels() {
    let lua = Lua::new();
    let nested = |depth| -> LuaValue {
        lua.load(format!(
            "local t = 1 for _ = 1, {depth} do t = {{ t }} end return t"
        ))
        .eval()
        .unwrap()
    };
    back(&lua, &nested(128));
    let control = LuaExecutionControl::default();
    let error = read(&lua, &control, "", "value", &nested(129)).unwrap_err();
    assert!(
        matches!(error, Failed::Raised(cause) if cause.to_string().contains("deeper than 128"))
    );
}

#[test]
fn converting_a_long_value_stops_with_the_script() {
    let lua = Lua::new();
    let long = json!(vec![[1]; 10_000]);
    let table = to_lua(&lua, &LuaExecutionControl::default(), &long).unwrap();
    let gone = LuaExecutionControl::default();
    gone.cancel();
    let late = LuaExecutionControl::new(cognigraph_query::ExecutionBudget {
        time_budget_ms: Some(0),
        ..Default::default()
    });
    late.start().unwrap_err();
    for (control, expected) in [
        (gone, crate::ScriptStop::Cancelled),
        (late, crate::ScriptStop::TimeBudget),
    ] {
        for error in [
            to_lua(&lua, &control, &long).unwrap_err(),
            read(&lua, &control, "", "value", &table).unwrap_err(),
        ] {
            assert!(matches!(error, Failed::Stopped(stop) if stop == expected));
        }
    }
}
