// The licence notices of the image: which packages count, where their texts
// come from, and that a missing one is refused.
import { afterAll, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import {
  collect,
  consolePackages,
  crateDir,
  linkedCrates,
  noticeFiles,
  type Package,
  render,
} from "../lib/notices";
import { leftOver } from "../third-party-notices";

const root = mkdtempSync(join(tmpdir(), "notices-"));
afterAll(() => rmSync(root, { recursive: true, force: true }));

function files(at: string, contents: Record<string, string>): string {
  mkdirSync(join(root, at), { recursive: true });
  for (const [path, text] of Object.entries(contents)) {
    mkdirSync(dirname(join(root, at, path)), { recursive: true });
    writeFileSync(join(root, at, path), text);
  }
  return join(root, at);
}

function pkg(name: string, contents: Record<string, string>, version = "1.0.0"): Package {
  return { name, version, license: "MIT", dir: files(`${name}-${version}`, contents) };
}

/** As long as the terms of a licence are. */
const terms = (first: string) => `${first}\n${"You may use this. ".repeat(30)}`;
const firstLine = ({ text }: { text: string }) => text.split("\n")[0];

test("the crates are those of the registry, each once", () => {
  const list = [
    "cognigraph-server v2.13.0 (/app/crates/cognigraph-server)|FSL-1.1-Apache-2.0",
    "serde v1.0.230|MIT OR Apache-2.0",
    "bon-macros v3.11.0 (proc-macro)|MIT OR Apache-2.0",
    "serde v1.0.230|MIT OR Apache-2.0 (*)",
    "luajit-src v210.7.5+63c8f1a|MIT",
    "",
  ].join("\n");
  expect(linkedCrates(list)).toEqual([
    { name: "serde", version: "1.0.230", license: "MIT OR Apache-2.0" },
    { name: "bon-macros", version: "3.11.0", license: "MIT OR Apache-2.0" },
    { name: "luajit-src", version: "210.7.5+63c8f1a", license: "MIT" },
  ]);
  // A crate patched with a local copy is somebody else's work too.
  expect(() => linkedCrates("redb v3.0.0 (/app/vendor/redb)|MIT")).toThrow("redb is neither");
  expect(() => linkedCrates("error: no such crate")).toThrow("Not a line of cargo tree");
});

test("a crate is found in the registry by name and version", () => {
  files("registry/index.crates.io-1/one-1.0.0", { "Cargo.toml": "" });
  expect(crateDir(join(root, "registry"), { name: "one", version: "1.0.0" })).toEndWith(
    "one-1.0.0",
  );
  expect(() => crateDir(join(root, "registry"), { name: "one", version: "2.0.0" })).toThrow(
    "one 2.0.0 is not in",
  );
});

test("notices are found in the package and in the code it carries", () => {
  const dir = files("wrapper", {
    "LICENSE-MIT": "a",
    "LICENCE.md": "b",
    AUTHORS: "c",
    UNLICENSE: "d",
    "MIT-LICENSE.txt": "g",
    "src/license.rs": "fn main() {}",
    "src/licenses.json": "{}",
    "licensing/readme.txt": "no",
    "vendor/lib/COPYING": "e",
    "node_modules/other/LICENSE": "f",
  });
  expect(noticeFiles(dir)).toEqual([
    "AUTHORS",
    "LICENCE.md",
    "LICENSE-MIT",
    "MIT-LICENSE.txt",
    "UNLICENSE",
    "vendor/lib/COPYING",
  ]);
});

test("a package without a text is refused by name, all of them at once", () => {
  const packages = [
    pkg("has", { LICENSE: terms("text") }),
    pkg("bare", { "README.md": "MIT" }),
    // It names two licences, whose terms are nowhere.
    pkg("names", { "LICENSE.txt": "This crate may be used under MIT or Zlib." }),
    // The terms of the code it carries, or a list of authors, are not its own.
    pkg("wraps", { "lib/LICENSE": terms("of the library"), AUTHORS: terms("somebody") }),
    pkg("empty", { LICENSE: " \n" }),
  ];
  let message = "";
  try {
    collect(packages, {}, root);
  } catch (error) {
    message = (error as Error).message;
  }
  for (const name of ["bare", "names", "wraps", "empty"]) {
    expect(message).toContain(`${name} 1.0.0 (MIT) has no notice text`);
  }
  expect(message).not.toContain("has 1.0.0");
  expect(message).toContain("notice-exceptions.json");
});

test("an exception says where the text is", () => {
  files(".", { "own.txt": "from the repository" });
  const packages = [
    pkg("core", { LICENSE: terms("of core"), "vendor/LICENSE": "of a library in core" }),
    pkg("part", {}),
    pkg("binding", { "lib/LICENSE": "of the C library" }),
    pkg("above", {}),
    pkg("unwritten", {}),
    pkg("readme", { "README.md": "# readme\n\n## License\n\nMIT, by me\n" }),
  ];
  const exceptions = {
    part: { text_of: "core", reason: "" },
    binding: { text_of: "binding", reason: "" },
    above: { text_of: "binding", reason: "" },
    unwritten: { file: "own.txt", reason: "" },
    readme: { section_of: "README.md", reason: "" },
    gone: { file: "own.txt", reason: "" },
  };
  const { noticed, used } = collect(packages, exceptions, root);
  const texts = Object.fromEntries(noticed.map((one) => [one.name, one.texts.map(firstLine)]));
  expect(texts.part).toEqual(["of core"]);
  expect(texts.binding).toContain("of the C library");
  expect(texts.above).toEqual(["of the C library"]);
  expect(texts.unwritten).toEqual(["from the repository"]);
  expect(texts.readme).toEqual(["MIT, by me"]);
  expect(leftOver(exceptions, used)).toEqual(["gone"]);
});

test("an exception that is wrong is refused", () => {
  const packages = [pkg("ships", { LICENSE: terms("text") }), pkg("lost", {})];
  const exceptions = {
    ships: { file: "own.txt", reason: "" },
    lost: { text_of: "absent", reason: "" },
  };
  expect(() => collect(packages, exceptions, root)).toThrow(
    /ships 1\.0\.0 ships its text: remove its exception[^]*lost 1\.0\.0: there is no text of absent/,
  );
});

test("an exception can be for one version", () => {
  files(".", { "old.txt": "of version 1" });
  const packages = [pkg("two", {}), pkg("two", { LICENSE: terms("of version 2") }, "2.0.0")];
  const exceptions = { "two@1.0.0": { file: "old.txt", reason: "" } };
  const { noticed, used } = collect(packages, exceptions, root);
  expect(noticed.map(({ texts }) => texts.map(firstLine))).toEqual([
    ["of version 1"],
    ["of version 2"],
  ]);
  expect(leftOver(exceptions, used)).toEqual([]);
});

test("a prebuilt file brings the packages it depends on, wherever they are installed", () => {
  const package_ = (name: string, dependencies: string[] = [], version = "1.0.0") =>
    JSON.stringify({
      name,
      version,
      license: "MIT",
      dependencies: Object.fromEntries(dependencies.map((of) => [of, "*"])),
    });
  const ui = files("ui", {
    "node_modules/plain/package.json": package_("plain", ["not-bundled"]),
    "node_modules/@x/built/package.json": package_("@x/built", ["shared", "deep"]),
    "node_modules/shared/package.json": package_("shared", ["deep"], "2.0.0"),
    "node_modules/deep/package.json": package_("deep", ["@x/built"]),
    "node_modules/@x/built/node_modules/shared/package.json": package_("shared"),
  });
  const list = {
    packages: ["node_modules/@x/built", "node_modules/plain"],
    prebuilt: ["node_modules/@x/built"],
  };
  const found = consolePackages(ui, list).map(({ name, version }) => `${name} ${version}`);
  // The older `shared` is the one the built file holds, and a circle ends.
  expect(found.sort()).toEqual(["@x/built 1.0.0", "deep 1.0.0", "plain 1.0.0", "shared 1.0.0"]);
  const missing = { packages: [], prebuilt: ["node_modules/plain"] };
  expect(() => consolePackages(ui, missing)).toThrow(
    "not-bundled, which node_modules/plain depends on, is not installed",
  );
});

test("the file has every package and each text once", () => {
  const mit = `${terms("MIT License\n")}\n\nPermission is hereby granted`;
  const packages = [
    pkg("b", { LICENSE: `${mit}\r\n`, "vendor/COPYING": "of the library" }),
    pkg("a", { LICENSE: mit.replaceAll("\n\n", "\n \n") }),
  ];
  const text = render([
    { title: "Linked", packages: collect(packages, {}, root).noticed },
    {
      title: "Bundled",
      packages: collect([pkg("c", { LICENSE: terms("another") })], {}, root).noticed,
    },
  ]);
  expect(text).toContain("Linked (2)\n----------\na 1.0.0: MIT [1]\nb 1.0.0: MIT [1, 2]\n");
  expect(text).toContain("Bundled (1)\n-----------\nc 1.0.0: MIT [3]\n");
  expect(text.split("Permission is hereby granted")).toHaveLength(2);
  expect(text).toContain("[1] a 1.0.0, b 1.0.0\n");
  expect(text).toContain("[2] b 1.0.0 (vendor/COPYING)\n");
});

test("the image is built with the notices of its edition", () => {
  const dockerfile = readFileSync(join(import.meta.dir, "../../Dockerfile"), "utf8");
  expect(dockerfile).toContain('--crates "/notices/$COGNIGRAPH_EDITION.txt"');
  expect(dockerfile).toContain("COPY --from=notices /out/ /usr/share/licenses/cognigraph/");
});
