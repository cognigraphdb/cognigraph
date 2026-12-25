//! What a script can reach: a fixed set of libraries, and nothing that loads
//! code, touches the machine or steers the engine.

use mlua::prelude::*;

/// The standard libraries a script may use. LuaJIT's base library, which mlua
/// always opens, already provides `coroutine`.
pub(crate) fn script_libraries() -> mlua::StdLib {
    mlua::StdLib::TABLE | mlua::StdLib::STRING | mlua::StdLib::BIT | mlua::StdLib::MATH
}

/// Library tables that may stay registered in the Lua registry.
const LOADED_LIBRARIES: [&str; 6] = ["_G", "coroutine", "table", "string", "bit", "math"];

/// Globals that must not exist: `print`, which writes to the server's
/// standard output, process, file and library access, the debug
/// and JIT controls, every way to compile or load code at run time, and the
/// garbage collector's controls.
///
/// LuaJIT runs a `__gc` finalizer with hooks switched off, so no
/// limit reaches the code inside one. `newproxy` is the only way a script
/// could create an object whose finalizer it writes: tables do not have
/// finalizers in Lua 5.1, and the userdata a script can hold
/// (`graph.null`, an integer beyond ±2^53 read from a document) have closed
/// metatables. `collectgarbage` and
/// `gcinfo` go with it: a script has no business steering the collector.
const FORBIDDEN_GLOBALS: [&str; 16] = [
    "print",
    "newproxy",
    "collectgarbage",
    "gcinfo",
    "os",
    "io",
    "package",
    "require",
    "module",
    "debug",
    "jit",
    "ffi",
    "load",
    "loadstring",
    "loadfile",
    "dofile",
];

/// Remove dangerous functions from the Lua environment and forget every
/// library that is not on the allow-list.
pub(crate) fn sandbox(lua: &Lua) -> Result<(), mlua::Error> {
    let globals = lua.globals();
    for name in FORBIDDEN_GLOBALS {
        globals.raw_set(name, mlua::Value::Nil)?;
    }
    // `_LOADED` and `_PRELOAD` are what `require` and `module` consult. No
    // script can reach them without the package or debug library, but nothing
    // outside the allow-list may be left there either.
    for registry_table in ["_LOADED", "_PRELOAD"] {
        let mlua::Value::Table(table) = lua.named_registry_value::<mlua::Value>(registry_table)?
        else {
            continue;
        };
        let mut names = Vec::new();
        for pair in table.pairs::<mlua::Value, mlua::Value>() {
            names.push(pair?.0);
        }
        for name in names {
            let allowed = registry_table == "_LOADED"
                && matches!(&name, mlua::Value::String(text)
                    if text.to_str().is_ok_and(|text| LOADED_LIBRARIES.contains(&&*text)));
            if !allowed {
                table.raw_set(name, mlua::Value::Nil)?;
            }
        }
    }
    Ok(())
}

/// Fail engine construction if anything forbidden is still reachable.
pub(crate) fn verify_sandbox(lua: &Lua) -> Result<(), mlua::Error> {
    let globals = lua.globals();
    for name in FORBIDDEN_GLOBALS {
        if !matches!(globals.raw_get::<mlua::Value>(name)?, mlua::Value::Nil) {
            return Err(mlua::Error::external(format!(
                "Lua sandbox left `{name}` reachable"
            )));
        }
    }
    for registry_table in ["_LOADED", "_PRELOAD"] {
        let mlua::Value::Table(table) = lua.named_registry_value::<mlua::Value>(registry_table)?
        else {
            continue;
        };
        for pair in table.pairs::<mlua::Value, mlua::Value>() {
            let name = pair?.0;
            let allowed = registry_table == "_LOADED"
                && matches!(&name, mlua::Value::String(text)
                    if text.to_str().is_ok_and(|text| LOADED_LIBRARIES.contains(&&*text)));
            if !allowed {
                return Err(mlua::Error::external(format!(
                    "Lua sandbox left a library registered in {registry_table}"
                )));
            }
        }
    }
    Ok(())
}

/// Disable JIT compilation so that instruction-count hooks fire reliably.
///
/// LuaJIT's JIT compiler can bypass debug hooks for tight loops, which
/// would allow `while true do end` to run forever despite the limit.
pub(crate) fn disable_jit(lua: &Lua) -> mlua::Result<()> {
    let jit: LuaTable = lua.globals().get("jit")?;
    jit.get::<LuaFunction>("off")?.call::<()>(())?;
    if jit.get::<LuaFunction>("status")?.call::<bool>(())? {
        return Err(mlua::Error::external("Cannot disable LuaJIT"));
    }
    Ok(())
}

#[cfg(test)]
#[path = "sandbox_tests.rs"]
mod tests;
