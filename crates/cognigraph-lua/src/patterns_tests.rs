//! The port answers exactly what LuaJIT's own pattern functions answer:
//! every case runs through both, and any difference in results, result
//! types or error messages is reported.

use mlua::prelude::*;

use super::FUNCTIONS;
use crate::LuaExecutionControl;
use crate::host::install;

/// A plain LuaJIT state with the original functions in `string` and the
/// port in `rs`.
fn both() -> Lua {
    let lua = Lua::new();
    let rs = lua.create_table().unwrap();
    install(&lua, &rs, LuaExecutionControl::default(), FUNCTIONS).unwrap();
    lua.globals().set("rs", rs).unwrap();
    lua
}

const HARNESS: &str = r#"
local function show(ok, ...)
  local out = { tostring(ok), tostring(select('#', ...)) }
  for i = 1, select('#', ...) do
    local v = select(i, ...)
    out[#out + 1] = type(v) .. ':' .. (type(v) == 'string' and string.format('%q', v) or tostring(v))
  end
  return table.concat(out, '|')
end
local function collect(f, ...)
  local ok, iter = pcall(f, ...)
  if not ok then return show(false, iter) end
  local out, n = {}, 0
  while n < 50 do
    local r = { pcall(iter) }
    out[#out + 1] = show(unpack(r))
    if not r[1] or r[2] == nil then break end
    n = n + 1
  end
  return table.concat(out, ' / ')
end
local function label(...)
  local subject, pattern = ...
  return string.format('%q', tostring(subject) .. ' ~ ' .. tostring(pattern))
end
mismatches, compared = {}, 0
function same(label, left, right)
  compared = compared + 1
  if left ~= right and #mismatches < 25 then
    mismatches[#mismatches + 1] = label .. '\n  luajit: ' .. left .. '\n  port:   ' .. right
  end
end
function compare(name, ...)
  same(name .. label(...),
    show(pcall(string[name], ...)), show(pcall(rs[name], ...)))
end
function compare_gmatch(...)
  same('gmatch ' .. label(...),
    collect(string.gmatch, ...), collect(rs.gmatch, ...))
end
"#;

const SUBJECTS: &str = r#"{
  '', 'a', 'aaa', 'hello world', '  hello  world  ', 'abcabc', 'THE (quick) fox',
  'x = 1, y = 22, z = 333', '[[nested]] [x]', 'a.b.c', '\0a\0', 'end$', 'f(a(b)c)d',
  '\195\188mlaut', 'key=value; k2=v2', '%d', '1e10', 'tab\tand\nnewline\v\f\r',
  'MiXeD_case-123', 'aXbXc', '((()))', 'x"y"z', '\127\128\255',
}"#;

const PATTERNS: &str = r#"{
  '', 'a', '^a', 'a$', '^$', 'l+', 'l*', 'l-', 'l?', 'o', '.', '..', '%a+', '%A+',
  '%d+', '%D', '%s*', '%S+', '%w+', '%W', '%p', '%P', '%l+', '%u+', '%x+', '%c',
  '%g+', '%G', '%z', '%Z+', '[aeiou]', '[^aeiou]+', '[a-z]+', '[%a_][%w_]*', '[%]]',
  '[]]', '[^]]', '[a-]', '[-a]', '(%w+)=(%w+)', '()a()', '(a)(b)(c)', '%((%w+)%)',
  '%b()', '%b[]', '%bxy', '%b""', '%f[%w]%w+', '%f[%W]', '%f[%z]', '(a+)%1', '(.)%1',
  '^(%w+)', '(h)(e)(l)(l)(o)', '$', 'a$b', '%$', '%.', '[%.]', '%', '[a', '[', '[^',
  '%b', '%b(', '%f', '%fa', '(a', 'a)', ')', '%1', '(()', '%0', '(%1)', '.-b',
  'x*$', '[%d%.]+', '%%', '%z+', '[\0]', '[%z]', '^(.-)%s*$', '(%d+)%.(%d+)',
  '%x%x', '[A-Z][a-z]*', '[%w-]+', '^%s*(.-)%s*$', '((a)(b))', '\0', 'a\0b',
  '[a-c-e]', '[%a-z]', '[z-a]', '%q', '%_', '%@', '%[', '%]', '%^', '^^', 'b*?',
  '(.-)(%d)', '()', '()()', '^()$', '%s+$', '[\128-\255]+', '%u%l*', '.-$',
}"#;

#[test]
fn find_and_match_agree_with_luajit() {
    let lua = both();
    let script = format!(
        r#"{HARNESS}
local subjects, patterns = {SUBJECTS}, {PATTERNS}
local inits = {{ nil, 1, 2, 3, -1, -2, -3, -100, 0, 4, 10, 100, 1.5, 2.9, -1.5, '2', 'x', true }}
for _, s in ipairs(subjects) do
  for _, p in ipairs(patterns) do
    compare('find', s, p)
    compare('match', s, p)
    for i = 1, 18 do
      compare('find', s, p, inits[i])
      compare('match', s, p, inits[i])
      compare('find', s, p, inits[i], true)
    end
    compare('find', s, p, 1, false)
    compare('find', s, p, 1, 0)
    compare('find', s, p, nil, true)
  end
end
return compared, table.concat(mismatches, '\n')"#
    );
    let (compared, mismatches): (u32, String) = lua.load(&script).eval().unwrap();
    assert!(compared > 100_000, "{compared}");
    assert!(mismatches.is_empty(), "{mismatches}");
}

#[test]
fn gsub_and_gmatch_agree_with_luajit() {
    let lua = both();
    let script = format!(
        r#"{HARNESS}
local subjects, patterns = {SUBJECTS}, {PATTERNS}
local function counted(...)
  local parts = {{ tostring(select('#', ...)) }}
  for i = 1, select('#', ...) do parts[#parts + 1] = tostring((select(i, ...))) end
  return table.concat(parts, ',')
end
local shared_error = {{}}
local repls = {{
  'x', '%0', '<%1>', '[%2]', '%%', '%', 'a%', '%a', '', '%1%1', 7, 1.5,
  {{ a = 'A', hello = 'HI', l = false, o = 0, ['1'] = 'one' }},
  setmetatable({{}}, {{ __index = function(_, key) return '<' .. tostring(key) .. '>' end }}),
  counted,
  function() return nil end,
  function() return false end,
  function() return {{}} end,
  function() return true end,
  function() error('boom') end,
  function() error(shared_error) end,
  true, nil,
}}
local limits = {{ nil, 0, 1, 2, -1, '1', 1.7, 'x' }}
for _, s in ipairs(subjects) do
  for _, p in ipairs(patterns) do
    compare_gmatch(s, p)
    for r = 1, 23 do
      compare('gsub', s, p, repls[r])
    end
    for l = 1, 8 do
      compare('gsub', s, p, '#', limits[l])
    end
  end
end
compare('gsub', 12345, 3, 9)
compare('gsub', 'abc', 'b', 9)
compare_gmatch(12345, '%d')
compare_gmatch('abc', 5)
compare('find', 12345, 34)
compare('find', 12345, '%d', '2')
compare('match', 3.5, '%.')
compare('find')
compare('find', 'a')
compare('find', 'a', {{}})
compare('match', nil, 'a')
compare('gsub', 'a')
compare('gsub', 'a', 'a')
compare('gsub', {{}}, 'a', 'b')
compare_gmatch('a')
compare_gmatch(nil, 'a')
return compared, table.concat(mismatches, '\n')"#
    );
    let (compared, mismatches): (u32, String) = lua.load(&script).eval().unwrap();
    assert!(compared > 75_000, "{compared}");
    assert!(mismatches.is_empty(), "{mismatches}");
}

/// Numbers that an `int` of C cannot hold: a position stands for the nearest
/// one, with which it is compared, because what LuaJIT makes of it depends on
/// the processor. A limit is cut to its low bits.
#[test]
fn numbers_outside_an_int_mean_the_same_on_every_processor() {
    let lua = both();
    let script = r#"
        local function nearest(name, s, p, n, ...)
          local int = n > 0 and 2147483647 or -2147483648
          same(name .. ' at ' .. tostring(n),
            show(pcall(string[name], s, p, int, ...)), show(pcall(rs[name], s, p, n, ...)))
        end
        for _, n in ipairs({ 4294967297, -4294967297, 2147483648, -2147483649, 2^53, -2^53, 1e300,
                             -1e300, 1/0, -1/0, 2147483647, -2147483648 }) do
          nearest('find', 'aaa(%(ba', 'b+', n)
          nearest('match', 'aaa(%(ba', 'b+', n)
          nearest('find', 'aaa', 'a', n, true)
          compare('gsub', 'aaa', 'a', 'b', n)
        end
        return compared, mismatches"#;
    let (compared, mismatches): (u32, Vec<String>) =
        lua.load(format!("{HARNESS}{script}")).eval().unwrap();
    assert_eq!(compared, 48);
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
fn deep_patterns_and_long_subjects_agree_with_luajit() {
    let lua = both();
    let script = format!(
        r#"{HARNESS}
local long = string.rep('ab', 5000) .. 'c'
for _, p in ipairs({{ 'c', 'a*c', '(ab)+c', '[ab]+c', '.-c', '^(.-)c$', '(a)(b)', 'b%f[%z]', '%bac' }}) do
  compare('find', long, p)
  compare('match', long, p)
  compare('gsub', long, p, '%0!')
  compare_gmatch(long, p)
end
for _, n in ipairs({{ 31, 32, 33, 40 }}) do
  compare('find', string.rep('x', 50), string.rep('()', n))
  compare('match', string.rep('x', 50), string.rep('(x)', n))
end
for _, n in ipairs({{ 100, 150, 199, 200, 201, 250, 400 }}) do
  compare('find', string.rep('a', n), string.rep('a?', n))
  compare('match', string.rep('a', n), string.rep('a', n))
  compare('match', string.rep('a', n), string.rep('(', n) .. string.rep(')', n))
end
compare('find', string.rep('a', 300), string.rep('a', 299) .. 'b', 1, true)
return compared, table.concat(mismatches, '\n')"#
    );
    let (compared, mismatches): (u32, String) = lua.load(&script).eval().unwrap();
    assert!(compared > 50, "{compared}");
    assert!(mismatches.is_empty(), "{mismatches}");
}

/// A call costs the script the instructions a call to LuaJIT's C function
/// cost: a loop of pattern calls stays under the same instruction limit.
#[test]
fn calls_cost_the_instructions_of_luajit_calls() {
    let lua = both();
    let count = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let counter = count.clone();
    lua.set_hook(
        mlua::HookTriggers::new().every_nth_instruction(1),
        move |_, _| {
            counter.set(counter.get() + 1);
            Ok(mlua::VmState::Continue)
        },
    )
    .unwrap();
    let script = |library: &str| {
        format!(
            "local lib = {library}
             local s = string.rep('one two three ', 200)
             local n = 0
             for w in lib.gmatch(s, '%a+') do n = n + #w end
             for i = 1, 200 do
               n = n + lib.find(s, 'two', i) + #lib.match(s, '%a+', i)
               n = n + select(2, lib.gsub('abc', 'b', 'x'))
             end
             local ok = pcall(lib.find, s, '%')
             return n"
        )
    };
    let mut costs = Vec::new();
    for library in ["string", "rs"] {
        count.set(0);
        let result: i64 = lua.load(script(library)).eval().unwrap();
        costs.push((result, count.get()));
    }
    assert_eq!(costs[0], costs[1], "(result, instructions): luajit, port");
}

/// A stop is the host's unwind, not a Lua error: `pcall` does not see it,
/// and it reaches the Rust caller of the script.
#[test]
fn a_stop_passes_through_pcall() {
    let lua = Lua::new_with(
        LuaStdLib::STRING | LuaStdLib::TABLE,
        LuaOptions::default().catch_rust_panics(false),
    )
    .unwrap();
    let control = LuaExecutionControl::default();
    control.cancel();
    let rs = lua.create_table().unwrap();
    install(&lua, &rs, control, FUNCTIONS).unwrap();
    lua.globals().set("rs", rs).unwrap();
    for call in [
        "rs.find(s, p)",
        "rs.match(s, p)",
        "rs.gsub(s, p, '')",
        "for _ in rs.gmatch(s, p) do end",
    ] {
        let script = format!(
            "local s, p = string.rep('a', 3000), '.-.-.-b' \
             pcall(function() {call} end) return 'caught'"
        );
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            lua.load(&script).eval::<String>()
        }));
        let payload = unwound.expect_err(&script);
        assert!(
            payload
                .downcast_ref::<crate::runtime::ExecutionStopped>()
                .is_some(),
            "{script}"
        );
    }
}
