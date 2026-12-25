//! The port sorts exactly as LuaJIT's own `table.sort` does: the same order,
//! the same comparisons in the same sequence and the same errors.

use mlua::prelude::*;

use super::FUNCTIONS;
use crate::{LuaExecutionControl, host};

/// `table.sort` is LuaJIT's, `rs.sort` the port.
fn both() -> Lua {
    let lua = Lua::new();
    let rs = lua.create_table().unwrap();
    host::install(&lua, &rs, LuaExecutionControl::default(), FUNCTIONS).unwrap();
    lua.globals().set("rs", rs).unwrap();
    lua
}

/// Runs a case with both and reports the first difference: `make()` gives a
/// new list, `comparison(log)` a comparison that logs its arguments.
const HARNESS: &str = r#"
local function show(v)
  if type(v) == 'table' then return v.id and ('#' .. v.id .. ':' .. tostring(v.key)) or 'table' end
  return type(v) .. ':' .. tostring(v)
end
local function run(sort, make, comparison)
  local list, log = make(), {}
  local function note(a, b) log[#log + 1] = show(a) .. '<' .. show(b) end
  local ok, err = pcall(sort, list, comparison and comparison(note))
  for i = 1, #list do log[#log + 1] = show(list[i]) end
  return tostring(ok) .. tostring(err) .. table.concat(log, ' ')
end
compared, mismatch = 0, nil
function same(name, make, comparison)
  compared = compared + 1
  local theirs, ours = run(table.sort, make, comparison), run(rs.sort, make, comparison)
  if theirs ~= ours then
    mismatch = mismatch or (name .. '\nluajit: ' .. theirs:sub(1, 400) .. '\nport:   ' .. ours:sub(1, 400))
  end
end
"#;

fn agree(script: &str) {
    let lua = both();
    let (compared, mismatch): (u32, Option<String>) = lua
        .load(format!("{HARNESS}{script} return compared, mismatch"))
        .eval()
        .unwrap();
    assert!(compared > 0);
    assert_eq!(mismatch, None);
}

#[test]
fn numbers_and_strings_come_out_in_luajits_order() {
    agree(
        r#"
        local shapes = {
          up = function(i) return i end, down = function(i, n) return n - i end,
          equal = function() return 7 end, few = function(i) return i % 3 end,
          mixed = function(i) return (i * 7919) % 104729 end,
          fractions = function(i) return ((i * 31) % 17) / 4 end,
          text = function(i) return ('k'):rep(i % 5) .. (i * 13) % 101 end,
          bytes = function(i) return string.char(i * 37 % 256, 0, i % 256) end,
        }
        for name, value in pairs(shapes) do
          for _, n in ipairs({ 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 15, 16, 17, 33, 100, 1000 }) do
            same(name .. n, function()
              local list = {} for i = 1, n do list[i] = value(i, n) end return list
            end)
          end
        end"#,
    );
}

/// Equal items keep the order LuaJIT would leave them in, and a comparison
/// with side effects sees the same calls.
#[test]
fn a_comparison_function_sees_the_same_calls() {
    agree(
        r#"
        local comparisons = {
          up = function(a, b) return a.key < b.key end,
          down = function(a, b) return a.key > b.key end,
          always = function() return true end,
          never = function() return false end,
          number = function(a, b) return a.key < b.key and 0 or nil end,
          fails = function(a, b) if a.id == 5 then error('boom') end return a.key < b.key end,
          fails_with_a_table = function(a) if a.id == 5 then error(setmetatable({}, { __tostring = function() return 'x' end })) end end,
        }
        for name, compare in pairs(comparisons) do
          for _, n in ipairs({ 0, 1, 2, 3, 4, 5, 8, 13, 50, 300 }) do
            for _, keys in ipairs({ 1, 2, 7, 1000 }) do
              same(name .. n .. '/' .. keys, function()
                local list = {}
                for i = 1, n do list[i] = { id = i, key = (i * 7919) % keys } end
                return list
              end, function(note) return function(a, b) note(a, b) return compare(a, b) end end)
            end
          end
        end"#,
    );
}

#[test]
fn metamethods_and_lists_that_cannot_be_sorted_behave_the_same() {
    agree(
        r#"
        local ordered = { __lt = function(a, b) return a.key < b.key end }
        same('metamethod', function()
          local list = {} for i = 1, 60 do list[i] = setmetatable({ id = i, key = i * 37 % 11 }, ordered) end
          return list
        end)
        for name, list in pairs({
          mixed = { 1, 'a', 2 }, text_and_number = { '10', 9 }, booleans = { true, false },
          tables = { {}, {} }, one = { {} }, gap = { 1, nil, 3 }, nan = { 0/0, 1, 0/0, 2, 3 },
          with_names = { 3, 1, 2, name = 'x' },
        }) do
          same(name, function()
            local copy = {} for k, v in pairs(list) do copy[k] = v end return copy
          end)
        end
        -- The comparison changes the list while it is sorted.
        same('changing', function() return { 5, 4, 3, 2, 1, 6, 7 } end, function()
          local calls = 0
          return function(a, b) calls = calls + 1 return a < b end
        end)"#,
    );
}

/// The arguments and the text and place of every error.
#[test]
fn wrong_arguments_raise_luajits_errors() {
    let lua = both();
    let differences: Vec<String> = lua
        .load(
            r#"
            local function compare(sort)
              local answers = {}
              for i, call in ipairs({
                function() sort() end, function() sort(nil) end, function() sort(1) end,
                function() sort('text') end, function() sort({}, 1) end,
                function() sort({}, {}) end, function() sort({}, nil, 5) end,
                function() sort({ 3, 1, 2, 5, 4 }, function() return true end) end,
                function() sort({ 1, 'a' }) end,
              }) do
                local ok, err = pcall(call)
                -- The sort is called through a local here, so both have its name.
                answers[i] = tostring(ok) .. tostring(err)
              end
              return answers
            end
            local theirs, ours, differences = compare(table.sort), compare(rs.sort), {}
            for i = 1, #theirs do
              if theirs[i] ~= ours[i] then differences[#differences + 1] = theirs[i] .. ' | ' .. ours[i] end
            end
            return differences"#,
        )
        .eval()
        .unwrap();
    assert_eq!(differences, Vec::<String>::new());
}
