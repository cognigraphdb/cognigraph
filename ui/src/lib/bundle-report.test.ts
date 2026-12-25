import { expect, test } from "bun:test";
import {
  bundledPackages,
  firstLoad,
  heavyInFirstLoad,
  type Metafile,
  pageAssets,
  unloadedStyles,
} from "./bundle-report.ts";

const html = `<!doctype html><html><head>
  <link rel="stylesheet" crossorigin href="/chunk-main.css"><script type="module" crossorigin src="/chunk-entry.js"></script></head>
  <body><div id="root"></div></body></html>`;

/** A split build: the entry statically imports a shared chunk, and the graph
 * and query screens are dynamic imports. */
function split(): Metafile {
  return {
    outputs: {
      "./index.html": { bytes: 500, inputs: {}, imports: [] },
      "./chunk-entry.js": {
        bytes: 1000,
        inputs: { "src/main.tsx": {}, "node_modules/react/index.js": {} },
        imports: [
          { path: "./chunk-shared.js", kind: "import-statement" },
          { path: "./chunk-graph.js", kind: "dynamic-import" },
          { path: "./chunk-query.js", kind: "dynamic-import" },
        ],
      },
      "./chunk-shared.js": {
        bytes: 200,
        inputs: { "node_modules/antd/es/button.js": {} },
        imports: [],
      },
      "./chunk-graph.js": {
        bytes: 5000,
        inputs: { "node_modules/@antv/g6/dist/g6.min.js": {}, "src/screens/GraphScreen.tsx": {} },
        imports: [{ path: "./chunk-entry.js", kind: "import-statement" }],
      },
      "./chunk-query.js": {
        bytes: 900,
        inputs: {
          "node_modules/@codemirror/view/dist/index.js": {},
          "node_modules/@lezer/highlight/dist/index.js": {},
        },
        imports: [{ path: "./chunk-entry.js", kind: "import-statement" }],
      },
      "./chunk-main.css": { bytes: 300, inputs: { "src/styles/base.css": {} }, imports: [] },
    },
  };
}

test("the page's assets are its stylesheets and module scripts", () => {
  expect(pageAssets(html)).toEqual(["./chunk-main.css", "./chunk-entry.js"]);
});

test("links other than stylesheets are not assets", () => {
  const withIcon = html.replace(
    "<head>",
    '<head><link rel="icon" href="/favicon-1.svg"><link rel="preconnect" href="/api">',
  );
  expect(pageAssets(withIcon)).toEqual(["./chunk-main.css", "./chunk-entry.js"]);
});

test("a page with no assets has none", () => {
  expect(pageAssets("<html><body></body></html>")).toEqual([]);
});

test("the first load follows static imports and stops at dynamic ones", () => {
  expect(firstLoad(split(), html)).toEqual([
    "./chunk-main.css",
    "./chunk-entry.js",
    "./chunk-shared.js",
  ]);
});

test("a static import chain is followed to its end, once per chunk", () => {
  const meta = split();
  const shared = meta.outputs["./chunk-shared.js"];
  if (!shared) throw new Error("fixture");
  shared.imports = [
    { path: "./chunk-entry.js", kind: "import-statement" },
    { path: "./chunk-graph.js", kind: "import-statement" },
  ];
  expect(firstLoad(meta, html)).toEqual([
    "./chunk-main.css",
    "./chunk-entry.js",
    "./chunk-shared.js",
    "./chunk-graph.js",
  ]);
});

test("a split build loads neither the graph library nor the editor at first", () => {
  const meta = split();
  expect(heavyInFirstLoad(meta, firstLoad(meta, html))).toEqual([]);
});

test("a graph library reached through a static import is reported", () => {
  const meta = split();
  const entry = meta.outputs["./chunk-entry.js"];
  if (!entry) throw new Error("fixture");
  entry.imports[1] = { path: "./chunk-graph.js", kind: "import-statement" };
  expect(heavyInFirstLoad(meta, firstLoad(meta, html))).toEqual([
    {
      library: "graph library",
      output: "./chunk-graph.js",
      input: "node_modules/@antv/g6/dist/g6.min.js",
    },
  ]);
});

test("every editor package in the first load is reported, one per input", () => {
  const meta = split();
  const entry = meta.outputs["./chunk-entry.js"];
  if (!entry) throw new Error("fixture");
  entry.inputs["node_modules/codemirror/dist/index.js"] = {};
  entry.inputs["node_modules/@codemirror/state/dist/index.js"] = {};
  entry.inputs["node_modules/@lezer/common/dist/index.js"] = {};
  expect(heavyInFirstLoad(meta, firstLoad(meta, html)).map((found) => found.input)).toEqual([
    "node_modules/codemirror/dist/index.js",
    "node_modules/@codemirror/state/dist/index.js",
    "node_modules/@lezer/common/dist/index.js",
  ]);
});

test("a package whose name only contains a library name is not reported", () => {
  const meta = split();
  const entry = meta.outputs["./chunk-entry.js"];
  if (!entry) throw new Error("fixture");
  entry.inputs["node_modules/my-codemirror-theme/index.js"] = {};
  entry.inputs["src/lib/codemirror-notes.ts"] = {};
  expect(heavyInFirstLoad(meta, firstLoad(meta, html))).toEqual([]);
});

test("a stylesheet the page does not load is reported", () => {
  const meta = split();
  meta.outputs["./chunk-editor.css"] = {
    bytes: 580,
    inputs: { "src/styles/cgql-editor.css": {} },
    imports: [],
  };
  expect(unloadedStyles(meta, firstLoad(meta, html))).toEqual(["./chunk-editor.css"]);
});

test("the page's own stylesheet is not reported", () => {
  const meta = split();
  expect(unloadedStyles(meta, firstLoad(meta, html))).toEqual([]);
});

test("the bundled packages are those with code in an output, wherever they are installed", () => {
  const meta = split();
  const entry = meta.outputs["./chunk-entry.js"];
  if (entry) {
    entry.inputs["../ui/node_modules/@antv/algorithm/node_modules/@antv/util/lib/index.js"] = {};
    entry.inputs["node_modules/react/jsx-runtime.js"] = {};
  }
  expect(bundledPackages(meta)).toEqual({
    packages: [
      "node_modules/@antv/algorithm/node_modules/@antv/util",
      "node_modules/@antv/g6",
      "node_modules/@codemirror/view",
      "node_modules/@lezer/highlight",
      "node_modules/antd",
      "node_modules/react",
    ],
    prebuilt: ["node_modules/@antv/g6"],
  });
});
