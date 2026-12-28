import { expect, spyOn, test } from "bun:test";
import { cgqlLanguage } from "./cgql-language.ts";

const warnings = spyOn(console, "warn");

/// Each piece of `text` with the style the highlighter gives it.
function tokens(text: string): [string, string][] {
  const found: [string, string][] = [];
  cgqlLanguage.language.parser.parse(text).iterate({
    enter(node) {
      if (node.name !== "Document") found.push([text.slice(node.from, node.to), node.name]);
    },
  });
  return found;
}

const source = (path: string) => Bun.file(new URL(`../../../${path}`, import.meta.url)).text();
const styleOf = (word: string) => tokens(word)[0]?.[1];

test("every function the engine registers is shown as a function", async () => {
  const table = await source("crates/cognigraph-query/src/functions/table.rs");
  // An entry too long for one line has its name on the next.
  const names = [...table.matchAll(/^ {4}def\(\s*"([A-Z_0-9]+)",/gm)].map((match) => match[1]!);
  expect(names.length).toBe(table.match(/^ {4}def\(/gm)!.length);
  expect(names.length).toBeGreaterThan(70);
  const plain = styleOf("some_name");
  const known = styleOf("LENGTH");
  expect(known).not.toBe(plain);
  expect(names.filter((name) => styleOf(name) !== known)).toEqual([]);
  // And nothing else: a word shown as a function should be callable.
  const module = await source("ui/src/lib/cgql-language.ts");
  const list = module.slice(module.indexOf("const functions"), module.indexOf("const parser"));
  const shown = [...list.matchAll(/"([A-Z_0-9]+)"/g)].map((match) => match[1]!);
  expect(shown.toSorted()).toEqual(names.toSorted());
});

test("every function AGGREGATE takes is shown as a word of the language", async () => {
  const engine = await source("crates/cognigraph-query/src/functions/aggregate.rs");
  const list = engine.match(/const AGGREGATES: \[&str; \d+\] = \[([^\]]+)\]/)![1]!;
  const names = [...list.matchAll(/"([A-Z_]+)"/g)].map((match) => match[1]!);
  expect(names).toContain("COUNT_DISTINCT");
  const styles = new Set([styleOf("LENGTH"), styleOf("COUNT")]);
  expect(names.filter((name) => !styles.has(styleOf(name)!))).toEqual([]);
});

test("a number is shown whole, with its fraction and exponent", () => {
  const number = styleOf("1");
  for (const text of ["1.5", "-1", "1e-7", "1.5E+3", "0e0"])
    expect(tokens(text)).toEqual([[text, number!]]);
  // An exponent has digits, and a second one is no part of the number.
  expect(tokens("1e").map(([text]) => text)).toEqual(["1", "e"]);
  expect(tokens("1e3e4").map(([text]) => text)).toEqual(["1e3", "e4"]);
});

test("the editor knows every style the highlighter names", () => {
  tokens('FOR d IN c // note\nRETURN [LENGTH(d.x), @y, "s", -1.5, true, null, { k: 1 } ? 1 : 2]');
  expect(warnings).not.toHaveBeenCalled();
});

test("every keyword of the grammar is shown as one", async () => {
  const grammar = await source("crates/cognigraph-query/src/grammar.pest");
  const words = [...grammar.matchAll(/^kw_\w+ = @\{ \^"([A-Z]+)"/gm)].map((match) => match[1]!);
  expect(words.length).toBeGreaterThan(30);
  const styles = new Set([styleOf("FOR"), styleOf("TRUE"), styleOf("NULL")]);
  expect(words.filter((word) => !styles.has(styleOf(word)!))).toEqual([]);
});

test("a name after a dot is a field, whatever it spells", () => {
  const field = tokens("d.title").at(-1)![1];
  for (const name of ["count", "length", "not", "null", "true"]) {
    expect(tokens(`d.${name}`).at(-1)).toEqual([name, field]);
    // The dot reaches one word only.
    expect(tokens(`d.${name} AND`).at(-1)).toEqual(["AND", styleOf("FOR")!]);
  }
});

test("a quoted name is one name", () => {
  for (const name of ["`my-items`", "`FOR d IN`", '`a"b`', "`a``b`", "`a // b`"]) {
    expect(tokens(`FOR d IN ${name} RETURN d`)[3]).toEqual([name, tokens("items")[0]![1]]);
    expect(tokens(`d.${name}`).at(-1)).toEqual([name, tokens("d.title").at(-1)![1]]);
  }
});

test("every operator is shown as one", () => {
  for (const operator of ["+", "-", "*", "/", "%", "==", "!=", "<", "<=", ">", ">="])
    expect(tokens(`d.a ${operator} b`)[3]).toEqual([operator, styleOf("==")!]);
});

test("a search source is shown as a keyword", () => {
  for (const name of ["VECTOR_SEARCH", "TEXT_SEARCH", "text_search"])
    expect(tokens(`FOR d IN ${name}(docs, @q)`)[3]).toEqual([name, styleOf("FOR")!]);
});
