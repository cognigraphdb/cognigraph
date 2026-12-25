//! A script that nests calls through the host ends at a limit, and the
//! process goes on.
//!
//! Every level of `string.gsub`, `pcall`, a coroutine and the like uses the
//! thread's own stack, which ends the whole process when it runs out. So a
//! defect here does not fail a test, it kills the test binary.

mod support;

use std::sync::Arc;
use std::time::Duration;

use cognigraph_core::GraphBackend;
use cognigraph_lua::{LuaEngine, LuaExecutionControl, ScriptError, ScriptFailure, ScriptStop};
use cognigraph_native::NativeBackend;
use cognigraph_query::ExecutionBudget;
use serde_json::{Value, json};
use support::finishes;

/// Each defines `nest(levels)`, which calls itself through one host function.
const ROUTES: [(&str, &str); 16] = [
    (
        "gsub with a function",
        "function nest(n) if n == 0 then return end
           string.gsub('x', 'x', function() nest(n - 1) end) end",
    ),
    (
        "gsub with a table",
        "function nest(n) local t t = setmetatable({}, { __index = function()
           n = n - 1 if n > 0 then return (('x'):gsub('x', t)) end return 'y' end })
           return (('x'):gsub('x', t)) end",
    ),
    (
        "pcall",
        "function nest(n) if n > 0 then pcall(nest, n - 1) end end",
    ),
    (
        "xpcall",
        "function nest(n) if n > 0 then xpcall(function() nest(n - 1) end, tostring) end end",
    ),
    (
        "table.sort",
        "function nest(n) if n == 0 then return end local done
           table.sort({ 1, 2 }, function(a, b)
             if not done then done = true nest(n - 1) end return a < b end) end",
    ),
    (
        "__lt called by table.sort",
        "function nest(n) local mt = {}
           local function sort() table.sort({ setmetatable({}, mt), setmetatable({}, mt) }) end
           mt.__lt = function() if n > 0 then n = n - 1 sort() end return false end
           sort() end",
    ),
    (
        "string.format",
        "function nest(n) local mt = {}
           mt.__tostring = function() n = n - 1
             if n > 0 then return string.format('%s', setmetatable({}, mt)) end return 'x' end
           return string.format('%s', setmetatable({}, mt)) end",
    ),
    (
        "coroutine.resume",
        "function nest(n) if n > 0 then coroutine.resume(coroutine.create(nest), n - 1) end end",
    ),
    (
        "coroutine.wrap",
        "function nest(n) if n > 0 then coroutine.wrap(nest)(n - 1) end end",
    ),
    (
        "several of them in turn",
        "function nest(n) if n <= 0 then return end
           local inner = function() nest(n - 1) end
           if n % 4 == 0 then pcall(inner)
           elseif n % 4 == 1 then coroutine.wrap(inner)()
           elseif n % 4 == 2 then string.gsub('x', 'x', inner)
           else table.sort({ 1, 2 }, function(a, b) inner() inner = tostring return a < b end) end end",
    ),
    (
        "pcall as __call, without a Lua function",
        "function nest(n) if n > 100 then setmetatable({}, { __call = pcall })() end end",
    ),
    (
        "table.sort as its own comparison, without a Lua function",
        "function nest(n) if n > 100 then
           local t = { table.sort } t[2] = t table.sort(t, table.sort) end end",
    ),
    (
        "a prepared chain of sorts in every coroutine",
        "local last = { 1, 2 } local chain = last
         for i = 1, 3000 do chain = { table.sort, chain } end
         function nest(n) if n <= 100 then return end
           local function go() coroutine.wrap(function() table.sort(chain, table.sort) end)() end
           last[1] = go last[2] = last setmetatable(last, { __lt = go }) go() end",
    ),
    (
        "tostring as its own __tostring",
        "function nest(n) if n > 100 then tostring(setmetatable({}, { __tostring = tostring })) end end",
    ),
    (
        "pcall as its own __call",
        "function nest(n) local mt = {} mt.__call = pcall setmetatable({}, mt)() end",
    ),
    (
        "xpcall as its own __call",
        "function nest(n) local mt = {} mt.__call = xpcall setmetatable({}, mt)(tostring) end",
    ),
];

/// Routes whose levels all use the Lua stack of one coroutine, which LuaJIT
/// bounds. Where that ends before the thread's stack is used up, the script
/// gets an error that it can catch, as from plain recursion. Which of the two
/// comes first depends on what a level costs on this processor.
const ON_ONE_LUA_STACK: [&str; 4] = [
    "table.sort",
    "__lt called by table.sort",
    "string.format",
    "table.sort as its own comparison, without a Lua function",
];

fn control() -> LuaExecutionControl {
    LuaExecutionControl::new(ExecutionBudget {
        time_budget_ms: Some(20_000),
        max_memory_bytes: Some(256 << 20),
        ..ExecutionBudget::default()
    })
}

fn engine(instructions: u64) -> LuaEngine {
    let engine = LuaEngine::with_control(control()).unwrap();
    engine.set_instruction_limit(Some(instructions));
    engine
}

/// The stop a script ended with, or its text when it was not stopped.
fn stop(result: Result<Value, ScriptError>) -> Result<ScriptStop, String> {
    match result {
        Err(error) => match error.failure {
            ScriptFailure::Stopped(stop) => Ok(stop),
            _ => Err(error.message),
        },
        Ok(value) => Err(format!("returned {value}")),
    }
}

#[test]
fn endless_nesting_ends_and_the_next_script_runs() {
    for (name, define) in ROUTES {
        let (outcome, after) = finishes(name, Duration::from_secs(60), move || {
            let engine = engine(20_000_000);
            let outcome = engine.execute(&format!("{define} nest(1e9) return 'came back'"));
            (
                outcome.map_err(|error| (stop(Err(error.clone())), error.to_string())),
                engine.execute("return 'next'").unwrap(),
            )
        });
        assert_eq!(after, json!("next"), "{name}");
        match (name, outcome) {
            ("tostring as its own __tostring", Err((Ok(ScriptStop::InstructionLimit), _))) => {}
            (_, Err((Ok(ScriptStop::CallDepth), _))) => {}
            // They catch the end of the Lua stack.
            (name, Ok(value)) if name.contains("pcall") => assert_eq!(value, json!("came back")),
            (name, Err((Err(_), text)))
                if ON_ONE_LUA_STACK.contains(&name) && text.contains("stack overflow") => {}
            (_, other) => panic!("{name}: {other:?}"),
        }
    }
}

/// The limit is far above what a script needs, whatever the route.
#[test]
fn four_hundred_levels_work_on_every_route() {
    for (name, define) in &ROUTES[..10] {
        let script = format!("{define} nest(400) return 'came back'");
        assert_eq!(
            engine(20_000_000).execute(&script).unwrap(),
            json!("came back"),
            "{name}"
        );
    }
}

/// The stack belongs to the script, so a caller with a small one, or with
/// little of it left, changes nothing.
#[test]
fn the_callers_stack_does_not_matter() {
    let script = format!("{} nest(400) return 'came back'", ROUTES[0].1);
    let small = std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(move || engine(20_000_000).execute(&script).unwrap())
        .unwrap();
    assert_eq!(small.join().unwrap(), json!("came back"));
}

#[test]
fn a_script_cannot_catch_the_stop_and_a_new_script_starts_afresh() {
    let engine = engine(20_000_000);
    for wrapper in [
        "pcall(nest, 1e9)",
        "xpcall(function() nest(1e9) end, function(e) return e end)",
        "coroutine.resume(coroutine.create(nest), 1e9)",
        "pcall(coroutine.wrap(nest), 1e9)",
    ] {
        let script = format!("{} {wrapper} return 'caught'", ROUTES[0].1);
        assert_eq!(
            stop(engine.execute(&script)),
            Ok(ScriptStop::CallDepth),
            "{wrapper}"
        );
        let ordinary = format!("{} nest(300) return 'fine'", ROUTES[0].1);
        assert_eq!(engine.execute(&ordinary).unwrap(), json!("fine"));
    }
}

/// Depth that was given back can be used again: only nesting counts.
#[test]
fn many_calls_that_return_are_not_nested() {
    let script = format!(
        "{} for i = 1, 300 do nest(300) end return 'fine'",
        ROUTES[2].1
    );
    assert_eq!(engine(100_000_000).execute(&script).unwrap(), json!("fine"));
}

/// What a binding needs is still there at the deepest level a script reaches:
/// a query, a deep value on its way in and out, and an error.
#[tokio::test(flavor = "multi_thread")]
async fn bindings_work_at_every_depth_a_script_can_reach() {
    let backend = NativeBackend::new();
    backend
        .create_document("docs", json!({"_key": "a", "n": 1}))
        .await
        .unwrap();
    let backend: Arc<dyn GraphBackend> = Arc::new(backend);
    let handle = tokio::runtime::Handle::current();
    let answers = tokio::task::spawn_blocking(move || {
        let deep = "local deep = 1 for i = 1, 90 do deep = { deep } end";
        [
            "graph.query('FOR d IN docs FILTER d.n == 1 SORT d.n RETURN MERGE(d, { x: @deep })', { deep = deep })",
            "graph.replace_document('docs', 'a', { n = 1, deep = deep }) graph.get_document('docs', 'a')",
            "pcall(graph.traverse, 'docs/a', { max_depth = 99 })",
        ]
        .map(|call| {
            let engine = LuaEngine::with_backend_control(
                backend.clone(),
                handle.clone(),
                true,
                control(),
            )
            .unwrap();
            engine.set_instruction_limit(Some(20_000_000));
            // The call runs at every level on the way down, the last included.
            let script = format!(
                "{deep} local function nest(n) string.gsub('x', 'x', function() {call} nest(n + 1) end) end nest(1)"
            );
            stop(engine.execute(&script))
        })
    })
    .await
    .unwrap();
    assert_eq!(answers, [const { Ok(ScriptStop::CallDepth) }; 3]);
}

/// One coroutine has a Lua stack that LuaJIT bounds. Plain recursion can meet
/// its end inside a binding, and it is the script's error there too.
#[tokio::test(flavor = "multi_thread")]
async fn a_lua_stack_that_ends_inside_a_binding_is_the_scripts_error() {
    let backend = NativeBackend::new();
    let document = json!({"_key": "1"});
    backend.create_document("docs", document).await.unwrap();
    let backend: Arc<dyn GraphBackend> = Arc::new(backend);
    let handle = tokio::runtime::Handle::current();
    let at_the_end = move |call: &str| {
        let script = format!(
            "local deepest = 0
             local function to(levels, call)
               if levels == 0 then call() return 0 end
               deepest = deepest + 1
               return to(levels - 1, call) + 1
             end
             pcall(to, 1e9)
             local last = deepest
             local failed = 0
             for levels = last - 100, last do
               local ok, e = pcall(to, levels, function() {call} end)
               if not ok then
                 failed = failed + 1
                 local code = type(e) == 'table' and e.code or type(e)
                 if code ~= 'string' and code ~= 'lua_script_error' then
                   return code .. ' at ' .. levels .. ' of ' .. last .. ': ' .. tostring(e)
                 end
                 if not tostring(e):find('stack overflow', 1, true) then return tostring(e) end
               end
             end
             if params.raise then to(last, function() {call} end) end
             return failed > 0"
        );
        let engine =
            LuaEngine::with_backend_control(backend.clone(), handle.clone(), true, control())
                .unwrap();
        engine.set_instruction_limit(Some(1_000_000_000));
        assert_eq!(
            engine.execute_with(&script, &json!({})).unwrap(),
            json!(true),
            "{call}"
        );
        for back in 0..20 {
            let script = script.replace("to(last,", &format!("to(last - {back},"));
            if let Err(error) = engine.execute_with(&script, &json!({ "raise": true })) {
                assert!(
                    matches!(error.failure, ScriptFailure::Script),
                    "{call}: {error:?}"
                );
            }
        }
    };
    tokio::task::spawn_blocking(move || {
        for call in [
            "graph.find_documents('docs', { limit = 1 })",
            "graph.create_document('docs', { a = { b = { 1, 2 } } })",
            "graph.query('RETURN @a', { a = { b = 1 } })",
            "graph.transaction(function() graph.get_document('docs', '1') end)",
            "graph.batch({ { op = 'insert', collection = 'docs', doc = {} } })",
            "graph.object({ a = 1 })",
            "utf8.sub('abc', 1, 2)",
            "string.gsub('abc', 'b', function(b) return b .. b end)",
            "string.gsub('abc', '%w', { a = 'x' })",
            "string.format('%s %d', {}, 1)",
            "table.sort({ 3, 1, 2 }, function(a, b) return a < b end)",
            "table.concat({ 1, 2 }, ',')",
            "tostring(setmetatable({}, { __tostring = function() return 'x' end }))",
            "assert(pcall(function() return 1 end))",
            "coroutine.wrap(function() coroutine.yield(1) end)()",
            "math.random(10)",
        ] {
            at_the_end(call);
        }
    })
    .await
    .unwrap();
}
