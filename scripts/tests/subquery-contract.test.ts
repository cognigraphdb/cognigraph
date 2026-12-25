// The subquery contract harness: bind variables, Lua literals, snapshot hashes
// and the surface calls produce exactly what the earlier Python harness sent
// and recorded, and its case lists name files that exist in the corpus.
// Expected strings and hashes were produced by CPython's json and hashlib.
import { afterEach, describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import {
  bindVars,
  COLLISIONS,
  CORPUS,
  DATASET,
  fixtures,
  invoke,
  luaValue,
  MUTATIONS,
  REJECTED,
  snapshotHash,
} from "../../docs/verification/harnesses/subquery-contract-http";
import { dumps, parseTyped } from "../lib/pyjson";
import { rejects } from "./rejects";

describe("bind variables", () => {
  test("every binds line is merged, later keys win, other lines are ignored", () => {
    const query = [
      "// a comment",
      '  // binds: {"offset": 10, "increment": 2}',
      "FOR x IN 1..3",
      '// binds: {"increment": 2.5, "name": "é"}',
      'RETURN "// binds: {\\"no\\": 1}"',
    ].join("\n");
    expect(dumps(bindVars(query))).toBe('{"offset": 10, "increment": 2.5, "name": "é"}');
    expect(bindVars("RETURN 1")).toEqual({});
  });

  test("an integral float stays a float, as Python sends it", () => {
    expect(dumps(bindVars('// binds: {"a": 1.0, "b": 1}'))).toBe('{"a": 1.0, "b": 1}');
  });
});

describe("Lua literals", () => {
  test("keep null and an empty object apart from nil and an empty list", () => {
    const value = parseTyped(
      '{"a":[1,2.0,null,true,"x\\"\\né"],"b":{},"c":[],"d":9007199254740993}',
    );
    expect(luaValue(value)).toBe(
      '{["a"]={1,2.0,graph.null,true,"x\\"\\né"},["b"]=graph.object(),["c"]={},["d"]=9007199254740993}',
    );
    expect(luaValue(null)).toBe("graph.null");
    expect(luaValue(false)).toBe("false");
  });
});

describe("snapshot hashes", () => {
  test("hash Python's json.dumps(value, sort_keys=True), ASCII-escaped", () => {
    const value = parseTyped(
      '{"documents":[{"_key":"d1","name":"Ana Müller","v":2.0,"n":null,"t":true}],"sq_results":[]}',
    );
    expect(snapshotHash(value)).toBe(
      "c2db297a87b642c98ef59f279fbefc6fda6282751a88f068fa0ac8b232fbd37b",
    );
  });
});

describe("case lists", () => {
  test("every rejected, mutation and collision case exists in the corpus", () => {
    for (const name of [...Object.keys(REJECTED), ...Object.keys(MUTATIONS)]) {
      expect(existsSync(join(CORPUS, name))).toBe(true);
    }
    const executed = new Set(
      readdirSync(join(CORPUS, "exec"))
        .filter((n) => n.startsWith("sq_") && n.endsWith(".cgql"))
        .map((n) => n.slice(0, -5)),
    );
    for (const name of COLLISIONS) expect(executed.has(name)).toBe(true);
  });

  test("fixtures list the dataset first, then every subquery file in path order", () => {
    const listed = fixtures();
    const keys = Object.keys(listed);
    expect(keys[0]).toBe("crates/cognigraph-query/tests/corpus/dataset.json");
    const rest = keys.slice(1);
    const parts = (p: string) => p.split("/");
    for (let i = 1; i < rest.length; i++) {
      const [a, b] = [parts(rest[i - 1] as string), parts(rest[i] as string)];
      expect(
        a[4] === b[4] ? (a[5] as string) < (b[5] as string) : (a[4] as string) < (b[4] as string),
      ).toBe(true);
    }
    expect(rest).toContain("crates/cognigraph-query/tests/corpus/exec/sq_nested_binds.cgql");
    expect(rest).toContain("crates/cognigraph-query/tests/corpus/exec/sq_nested_binds.json");
    expect(rest.every((p) => p.split("/")[5]?.startsWith("sq_"))).toBe(true);
    expect(listed[keys[0] as string]).toBe(
      createHash("sha256").update(readFileSync(DATASET)).digest("hex"),
    );
  });
});

describe("surface calls", () => {
  const servers: { stop: (force: boolean) => void }[] = [];
  afterEach(() => {
    for (const server of servers.splice(0)) server.stop(true);
  });
  function fake(handler: (path: string, body: string) => Response) {
    const seen: { path: string; body: string; auth: string | null }[] = [];
    const server = Bun.serve({
      hostname: "127.0.0.1",
      port: 0,
      async fetch(request) {
        const body = await request.text();
        const path = new URL(request.url).pathname;
        seen.push({ path, body, auth: request.headers.get("authorization") });
        return handler(path, body);
      },
    });
    servers.push(server);
    return { base: `http://127.0.0.1:${server.port}`, seen };
  }

  test("an HTTP surface returns its rows, or its error body and status", async () => {
    const query = '// binds: {"increment": 2.0}\nRETURN @increment';
    const ok = fake(() => Response.json({ results: [2.0] }));
    expect(await invoke(ok.base, "t0", "/api/query", query)).toEqual([true, [2], 200]);
    expect(ok.seen[0]).toEqual({
      path: "/api/query",
      body: dumps({ query, bind_vars: parseTyped('{"increment": 2.0}') }),
      auth: "Bearer t0",
    });
    const failing = fake(() => Response.json({ error: "Validation error: x" }, { status: 400 }));
    expect(await invoke(failing.base, "t0", "/api/search/query", query)).toEqual([
      false,
      { error: "Validation error: x" },
      400,
    ]);
  });

  test("the Lua surface wraps the query in pcall with Lua bind literals", async () => {
    const query = '// binds: {"offset": 10}\nRETURN @offset';
    const lua = fake(() => Response.json({ result: { ok: false, value: "boom" } }));
    expect(await invoke(lua.base, "t1", "lua", query)).toEqual([false, "boom", 200]);
    const script = JSON.parse(lua.seen[0]?.body as string).script;
    expect(lua.seen[0]?.path).toBe("/api/lua/execute");
    expect(script).toBe(
      `local ok,value=pcall(function() return graph.query([==[${query}]==],{["offset"]=10}) end); if not ok then value=tostring(value) end; return {ok=ok,value=value}`,
    );
  });

  test("a connection failure on an HTTP surface surfaces as itself", async () => {
    const closed = fake(() => new Response());
    servers.pop()?.stop(true);
    const failure = await invoke(closed.base, "t3", "/api/query", "RETURN 1").catch(
      (error) => error,
    );
    expect(failure).toBeInstanceOf(Error);
    expect(failure).not.toBeInstanceOf(SyntaxError);
  });

  test("a failing call outside the surfaces is an error, not a result", async () => {
    const failing = fake(() => new Response("nope", { status: 500 }));
    (await rejects(invoke(failing.base, "t2", "lua", "RETURN 1"))).toThrow("500");
  });
});
