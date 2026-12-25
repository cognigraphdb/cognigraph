// The loads of scripts/load-test.ts: what the clients of each send.
import type { Call, Clients } from "./load";

export const PEOPLE = 100_000;
/** Documents of `TEXT_BYTES` each. */
export const TEXTS = 4_000;
export const TEXT_BYTES = 50_000;
/** Documents that many clients count up at once. */
export const COUNTERS = 10;

/** The limits under which the loads of the largest values run, so that they
 * fit a common machine: what counts is the share of slots times budget. */
export const SMALL = { slots: 8, budget: 128 * 2 ** 20 };

export interface Load {
  name: string;
  question: string;
  config?: Record<string, string>;
  /** `n` is the largest with which `fit` was answered. */
  clients: (n: number) => Clients[];
  /** A call whose size is first raised, up to `most`, until the memory budget
   * refuses it. The load is then measured against slots times budget. */
  fit?: { call: (n: number) => Call; most: number };
}

const any = (count: number) => Math.floor(Math.random() * count);
const lua = (kind: string, script: string, params: object = {}): Call => ({
  kind,
  path: "/api/lua/execute",
  body: { script, params },
});
const read = (kind: string, query: string, bind_vars: object = {}): Call => ({
  kind,
  path: "/api/search/query",
  body: { query, bind_vars },
});
const write = (kind: string, query: string, bind_vars: object = {}): Call => ({
  kind,
  path: "/api/query",
  body: { query, bind_vars },
});

/** Clients that ask for little, to see what the load does to others. */
const others: Clients[] = [
  { count: 1, isProbe: true, pause: 20, next: () => ({ kind: "other: health", path: "/health" }) },
  {
    count: 1,
    isProbe: true,
    pause: 20,
    next: () => ({ kind: "other: one document", path: `/api/documents/people/p${any(PEOPLE)}` }),
  },
];

const cpuScript = () =>
  lua("Lua, CPU only", "local x = 0 for i = 1, 2e7 do x = (x * 31 + i) % 1000003 end return x");
const queryScript = () =>
  lua(
    "Lua with queries",
    `local n = 0
     for i = 1, 20 do
       local rows = graph.query('FOR p IN people FILTER p.city == @c LIMIT 50 RETURN p', { c = params.c + i })
       for _, row in ipairs(rows) do n = n + row.age end
     end
     return n`,
    { c: any(900) },
  );
const largeScript = () =>
  lua(
    "Lua with a large result",
    "return graph.query('FOR p IN people LIMIT @at, 5000 RETURN p', { at = params.at })",
    { at: any(PEOPLE - 5000) },
  );
const countUp = `return graph.transaction(function()
  local doc = graph.get_document('counters', params.k)
  graph.update_document('counters', params.k, { n = doc.n + 1 })
end)`;

const lookups = () =>
  read("CGQL by index", "FOR p IN people FILTER p.city == @c RETURN p.name", { c: any(1000) });
const scans = () =>
  read(
    "CGQL scan",
    "FOR p IN people FILTER p.age > @a COLLECT city = p.city AGGREGATE s = SUM(p.age) SORT s DESC LIMIT 10 RETURN {city, s}",
    { a: any(80) },
  );
const sorts = () => read("CGQL sort", "FOR p IN people SORT p.name DESC LIMIT 100 RETURN p");

const countWithCgql = (keys: number) =>
  write(
    "count up with CGQL",
    "FOR c IN counters FILTER c._key == @k UPDATE c._key WITH { n: c.n + 1 } IN counters",
    { k: `c${any(keys)}` },
  );
const countWithLua = (keys: number) => lua("count up with Lua", countUp, { k: `c${any(keys)}` });
const insert = (at = any(2_000)): Call => ({
  kind: "insert 100 over HTTP",
  path: "/api/batch",
  body: {
    ops: Array.from({ length: 100 }, (_, index) => ({
      op: "upsert",
      collection: "events",
      doc: { _key: `e${at * 100 + index}`, at, note: "x".repeat(200) },
    })),
  },
});

export const COUNTER_KEYS = { few: COUNTERS, many: 20_000 };
const writers = (keys: number): Clients[] => [
  { count: 12, next: () => countWithCgql(keys) },
  { count: 12, next: () => countWithLua(keys) },
  { count: 4, next: () => insert() },
];

const small = {
  COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES: String(SMALL.slots),
  COGNIGRAPH_CGQL_MAX_MEMORY_BYTES: String(SMALL.budget),
};
/** Four requests for each slot, all as large as they can be. */
const largest = (
  name: string,
  question: string,
  call: (n: number) => Call,
  most: number,
): Load => ({
  name,
  question,
  config: small,
  fit: { call, most },
  clients: (n) => [{ count: SMALL.slots * 4, next: () => call(n) }, ...others],
});

const fill = "local t = {} for i = 1, params.n do t[i] = string.rep('x', 1000) .. i end";
const texts = "FOR t IN texts LIMIT @n RETURN t.body";
const kept = `LET all = (${texts}) RETURN LENGTH(all)`;

export const LOADS: Load[] = [
  {
    name: "lua-cpu",
    question: "Many scripts that only compute",
    clients: () => [{ count: 24, next: cpuScript }, ...others],
  },
  {
    name: "lua-queries",
    question: "Many scripts that query",
    clients: () => [{ count: 24, next: queryScript }, ...others],
  },
  {
    name: "lua-large",
    question: "Many scripts with a large result",
    clients: () => [{ count: 24, next: largeScript }, ...others],
  },
  {
    name: "cgql",
    question: "Many queries",
    clients: () => [
      { count: 24, next: lookups },
      { count: 12, next: scans },
      { count: 12, next: sorts },
      ...others,
    ],
  },
  {
    name: "cgql-and-lua",
    question: "The same queries with scripts beside them",
    clients: () => [
      { count: 24, next: lookups },
      { count: 12, next: scans },
      { count: 12, next: sorts },
      { count: 12, next: cpuScript },
      { count: 12, next: queryScript },
      ...others,
    ],
  },
  {
    name: "writes-few",
    question: `Parallel writes on ${COUNTERS} documents`,
    clients: () => [...writers(COUNTER_KEYS.few), ...others],
  },
  {
    name: "writes-many",
    question: `Parallel writes on ${COUNTER_KEYS.many} documents`,
    clients: () => [...writers(COUNTER_KEYS.many), ...others],
  },
  {
    name: "points",
    question: "One document by its key, and a query for one, 128 clients",
    clients: () => [
      {
        count: 64,
        next: () => ({ kind: "one document", path: `/api/documents/people/p${any(PEOPLE)}` }),
      },
      {
        count: 64,
        next: () =>
          read("CGQL by key", "FOR p IN people FILTER p._key == @k RETURN p", {
            k: `p${any(PEOPLE)}`,
          }),
      },
    ],
  },
  largest(
    "largest-query-kept",
    "Queries that keep as much as they may and return little",
    (n) => read("query", kept, { n }),
    TEXTS,
  ),
  largest(
    "largest-query-texts",
    "Queries that return as much text as they may",
    (n) => read("query", texts, { n }),
    TEXTS,
  ),
  largest(
    "largest-query-objects",
    "Queries that return as many small objects as they may",
    (n) =>
      read("query", "FOR c IN counters LIMIT @n RETURN (FOR p IN people LIMIT 100 RETURN p)", {
        n,
      }),
    10_000,
  ),
  largest(
    "largest-script-kept",
    "Scripts that hold as much as they may and return little",
    (n) => lua("script", `${fill} return #t`, { n }),
    200_000,
  ),
  largest(
    "largest-script-returned",
    "Scripts that return as much as they may",
    (n) => lua("script", `${fill} return t`, { n }),
    200_000,
  ),
  largest(
    "largest-script-and-query",
    "Scripts that hold as much as they may while a query keeps as much as it may",
    (n) =>
      lua(
        "script",
        `${fill}
         return #t + graph.query(params.kept, { n = 800 })[1]`,
        { n, kept },
      ),
    200_000,
  ),
];

/** Everything at once, with clients that go away and scripts that are
 * stopped, for as long as the caller says. */
export const MIXED: Load = {
  name: "mixed",
  question: "Mixed work for a long time: does the memory come back",
  clients: () => [
    { count: 8, next: lookups, pause: 5 },
    { count: 2, next: scans, pause: 20 },
    { count: 2, next: sorts, pause: 20 },
    { count: 2, next: cpuScript, pause: 20 },
    { count: 4, next: queryScript, pause: 10 },
    { count: 2, next: largeScript, pause: 50 },
    { count: 2, next: () => countWithCgql(COUNTER_KEYS.many), pause: 5 },
    { count: 2, next: () => countWithLua(COUNTER_KEYS.many), pause: 5 },
    { count: 1, next: () => insert(), pause: 20 },
    {
      count: 2,
      pause: 50,
      next: () => ({
        ...lua(
          "Lua, client leaves",
          "local s = ('x'):rep(5e7) while true do local t = s:upper() end",
        ),
        leaveAfter: 100,
      }),
    },
    {
      count: 1,
      pause: 50,
      next: () =>
        lua(
          "Lua over its memory",
          "local t = {} while true do t[#t + 1] = ('x'):rep(1e6) .. #t end",
        ),
    },
    ...others,
  ],
};
