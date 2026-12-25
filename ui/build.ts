// Builds the console into dist/ (`bun run build`). Screens that need the
// graph library or the code editor are split into chunks loaded when the
// screen opens. The build fails if the first load (the page's assets and
// their static imports) contains either library, or if it wrote a
// stylesheet the page does not load. It prints the size of every output,
// uncompressed and gzip.

import { readdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import {
  bundledPackages,
  firstLoad,
  heavyInFirstLoad,
  type Metafile,
  unloadedStyles,
} from "./src/lib/bundle-report.ts";

const outdir = join(import.meta.dir, "dist");
rmSync(outdir, { recursive: true, force: true });

const result = await Bun.build({
  entrypoints: [join(import.meta.dir, "index.html")],
  outdir,
  minify: true,
  splitting: true,
  publicPath: "/",
  define: { "process.env.COGNIGRAPH_UI_DEV_API_PORT": "null" },
  metafile: true,
});
for (const log of result.logs) console.error(log);
if (!result.success) process.exit(1);

const meta = result.metafile as unknown as Metafile;
// For the licence notices, scripts/third-party-notices.ts.
await Bun.write(
  join(import.meta.dir, "bundled-packages.json"),
  `${JSON.stringify(bundledPackages(meta), null, 2)}\n`,
);
const html = await Bun.file(join(outdir, "index.html")).text();
const first = firstLoad(meta, html);

async function size(output: string) {
  const bytes = await Bun.file(join(outdir, output)).bytes();
  return { raw: bytes.length, gzip: Bun.gzipSync(bytes).length };
}

const rows: string[] = [];
const totals = { raw: 0, gzip: 0 };
for (const output of Object.keys(meta.outputs).sort()) {
  const { raw, gzip } = await size(output);
  const loaded = first.includes(output) || output === "./index.html";
  if (loaded) {
    totals.raw += raw;
    totals.gzip += gzip;
  }
  const entry = meta.outputs[output]?.entryPoint;
  const label = loaded ? "first load" : `on demand${entry ? ` (${entry})` : ""}`;
  rows.push(
    `  ${output.padEnd(32)} ${String(raw).padStart(9)} B ${String(gzip).padStart(9)} B gzip  ${label}`,
  );
}
// Files the bundler copies (images) are not in the metafile; they load
// where they are used.
for (const file of readdirSync(outdir).sort()) {
  if (meta.outputs[`./${file}`]) continue;
  const { raw, gzip } = await size(`./${file}`);
  rows.push(
    `  ${`./${file}`.padEnd(32)} ${String(raw).padStart(9)} B ${String(gzip).padStart(9)} B gzip  asset`,
  );
}
console.log(`dist/: ${rows.length} files`);
console.log(rows.join("\n"));
console.log(`first load: ${totals.raw} B, ${totals.gzip} B gzip`);

const heavy = heavyInFirstLoad(meta, first);
const unloaded = unloadedStyles(meta, first);
for (const { library, output, input } of heavy) {
  console.error(`the first load contains the ${library}: ${input} in ${output}`);
}
for (const output of unloaded) {
  console.error(`the page does not load the stylesheet ${output}; import its CSS from main.tsx`);
}
if (heavy.length > 0 || unloaded.length > 0) process.exit(1);
