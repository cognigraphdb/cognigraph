//! When the walk of a table stops. What it answers is tested with the values.

use super::*;
use crate::failure::Failed;

/// A script that is out of time ends as such in any case, but only once its
/// last call returns, so the walk has to look by itself.
#[test]
fn a_walk_stops_soon_after_the_script_is_out_of_time() {
    let lua = Lua::new();
    let long: LuaTable = lua
        .load("local t = {} for i = 1, 100000 do t[i] = i end return t")
        .eval()
        .unwrap();
    let control = LuaExecutionControl::default();
    control.cancel();
    let records = lua.create_table().unwrap();
    let floats = WholeFloats::of(&lua).unwrap();
    let mut reader = Reader::new(&control, records, floats);
    let fault = reader.value(&LuaValue::Table(long), |n| n).unwrap_err();
    assert!(matches!(*fault, Fault::Ended(Failed::Stopped(_))));
    assert!(reader.built < 2 * CHECK_EVERY, "{} bytes", reader.built);
}
