//! The port of `table.insert` leaves exactly what LuaJIT's own leaves.

use mlua::prelude::*;

use crate::LuaExecutionControl;

/// `table.insert` is LuaJIT's, `rs.insert` the port.
fn both() -> Lua {
    let lua = Lua::new();
    let rs = lua.create_table().unwrap();
    let tables: LuaTable = lua.globals().get("table").unwrap();
    let original = tables.get("insert").unwrap();
    super::install(&lua, original, &rs, LuaExecutionControl::default()).unwrap();
    lua.globals().set("rs", rs).unwrap();
    lua
}

/// `same` calls both with the same arguments on new tables and compares
/// answers, errors and tables.
const HARNESS: &str = r#"
local function show(v) return type(v) .. ':' .. tostring(v) end
local function run(insert, make, ...)
  local t = make()
  local answer = { pcall(insert, t, ...) }
  for i = 1, #answer do answer[i] = show(answer[i]) end
  local keys = {}
  for k, v in pairs(t) do keys[#keys + 1] = show(k) .. '=' .. show(v) end
  table.sort(keys)
  return #answer .. table.concat(answer, ' ') .. ' | ' .. table.concat(keys, ' ')
end
compared, mismatch = 0, nil
function same(name, make, ...)
  compared = compared + 1
  local theirs, ours = run(table.insert, make, ...), run(rs.insert, make, ...)
  if theirs ~= ours then
    mismatch = mismatch or (name .. '\nluajit: ' .. theirs .. '\nport:   ' .. ours)
  end
end
"#;

#[test]
fn values_land_where_luajit_puts_them() {
    let lua = both();
    let script = r#"
        local makes = {
          empty = function() return {} end,
          one = function() return { 'a' } end,
          five = function() return { 1, 2, 3, 4, 5 } end,
          named = function() return { 1, 2, x = 3, [10] = 4 } end,
          forty = function() local t = {} for i = 1, 40 do t[i] = i end return t end,
          holes = function() return { 1, nil, 3, nil, nil, 6 } end,
          closed = function() return setmetatable({ 1, 2 }, {
            __newindex = function() error('called') end, __index = function() return 'called' end }) end,
        }
        for name, make in pairs(makes) do
          same(name, make, 'v')
          same(name .. ' nil', make, nil)
          same(name .. ' nothing', make)
          same(name .. ' too many', make, 1, 2, 3)
          for _, at in ipairs({ 1, 2, 3, 0, -1, -7, 5, 6, 7, 20, 24, 25, 26, 41, 2.9, -2.9, '2', ' 0x2 ', 'x',
                                2^31 - 1, {}, true }) do
            same(name .. ' at ' .. tostring(at), make, at, 'v')
            same(name .. ' nil at ' .. tostring(at), make, at, nil)
          end
        end
        same('not a table', function() return {} end, 1)
        local ours, theirs = { pcall(rs.insert, 5, 1) }, { pcall(table.insert, 5, 1) }
        compared = compared + 1
        if ours[2] ~= theirs[2] then mismatch = mismatch or ours[2] .. theirs[2] end
        return compared, mismatch"#;
    let (compared, mismatch): (u32, Option<String>) =
        lua.load(format!("{HARNESS}{script}")).eval().unwrap();
    assert!(compared > 200, "{compared}");
    assert_eq!(mismatch, None);
}

/// A position that an `int` of C cannot hold stands for the nearest one. It
/// is compared with that one: what LuaJIT makes of such a number depends on
/// the processor, and on x86-64 each call takes it 2^31 rounds.
#[test]
fn a_position_beyond_an_int_stands_for_the_nearest() {
    let lua = both();
    let script = r#"
        local function make() return { 1, 2 } end
        local nearest = run(table.insert, make, 2^31 - 1, 'v')
        local wrong = {}
        for _, at in ipairs({ 2^31, 2^32, 2^32 + 1, 2^33, 2^40, 2^63, 2^64, 1e300, 1/0, '1e300' }) do
          local ours = run(rs.insert, make, at, 'v')
          if ours ~= nearest then wrong[#wrong + 1] = tostring(at) .. ': ' .. ours end
        end
        return nearest, table.concat(wrong, '\n')"#;
    let (nearest, wrong): (String, String) = lua.load(format!("{HARNESS}{script}")).eval().unwrap();
    assert!(nearest.contains("number:2147483647=string:v"), "{nearest}");
    assert_eq!(wrong, "");
}

/// The error names the line that called the function.
#[test]
fn an_error_names_the_calling_line() {
    let lua = both();
    let texts: (String, String) = lua
        .load(
            "local function text(f) return select(2, pcall(function() f({}) end)) end
             return text(table.insert), text(rs.insert)",
        )
        .set_name("=script")
        .eval()
        .unwrap();
    assert_eq!(texts.0, texts.1);
    assert!(texts.1.starts_with("script:1:"), "{}", texts.1);
}
