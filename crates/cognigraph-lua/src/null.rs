//! `graph.null`: the value that stands for a JSON `null` in a script.
//!
//! A Lua table cannot hold `nil`, so a stored null is a value of its own:
//! mlua's null, a light userdata. It equals itself, which is how a script
//! tests for it. Only one such value can exist in a script, so what all light
//! userdata share, their metatable, is what gives it a name in text and in
//! error messages.

use mlua::prelude::*;

/// Gives null its text and its error messages, and returns it. The functions
/// are Lua, so an error names the line of the script that used the null.
pub(crate) fn install(lua: &Lua) -> LuaResult<LuaValue> {
    let metatable: LuaTable = lua
        .load(
            r#"local raise = error
               local function refuse(what)
                   return function() raise("attempt to " .. what .. " a null value", 2) end
               end
               local arithmetic = refuse("perform arithmetic on")
               return {
                   __metatable = false,
                   __tostring = function() return "null" end,
                   __index = refuse("index"), __newindex = refuse("index"),
                   __call = refuse("call"), __concat = refuse("concatenate"),
                   __add = arithmetic, __sub = arithmetic, __mul = arithmetic,
                   __div = arithmetic, __mod = arithmetic, __pow = arithmetic,
                   __unm = arithmetic,
               }"#,
        )
        .set_name("=null")
        .set_mode(mlua::chunk::ChunkMode::Text)
        .eval()?;
    lua.set_type_metatable::<LuaLightUserData>(Some(metatable));
    Ok(LuaValue::NULL)
}
