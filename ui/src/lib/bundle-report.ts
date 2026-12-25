// What the console's build puts in front of the login page. The build
// (`ui/build.ts`) splits the screens that need the graph library or the
// code editor into chunks loaded on demand; these helpers read the bundler's
// metafile to check that the first load stays free of both, and that every
// stylesheet the build writes is one the page loads.

export interface MetafileOutput {
  bytes: number;
  inputs: Record<string, unknown>;
  imports: { path: string; kind: string }[];
  entryPoint?: string;
}

export interface Metafile {
  outputs: Record<string, MetafileOutput>;
}

export interface BundledPackages {
  /** Directories of the packages whose code is in the bundle. */
  packages: string[];
  /** Those that came as one built file, which holds the packages they depend
   * on without naming them. */
  prebuilt: string[];
}

/** The packages in the bundle, whose licence notices go with the image. The
 * directories are relative to the console. */
export function bundledPackages(meta: Metafile): BundledPackages {
  const packages = new Set<string>();
  const prebuilt = new Set<string>();
  const inputs = Object.values(meta.outputs).flatMap((output) => Object.keys(output.inputs));
  for (const input of inputs) {
    const path = /(?:^|\/)(node_modules\/(?:.*\/node_modules\/)?(?:@[^/]+\/)?[^/]+)\//.exec(
      input,
    )?.[1];
    if (!path) continue;
    packages.add(path);
    if (/\.min\.(js|mjs|cjs)$/.test(input)) prebuilt.add(path);
  }
  return { packages: [...packages].sort(), prebuilt: [...prebuilt].sort() };
}

/** Libraries only some screens use, by the package paths they come from. */
export const DEFERRED_LIBRARIES = [
  { library: "graph library", pattern: /(^|\/)node_modules\/@antv\// },
  { library: "code editor", pattern: /(^|\/)node_modules\/(@codemirror|codemirror|@lezer)\// },
] as const;

/** Stylesheets and module scripts named by the page, as metafile output
 * keys (`./name`). */
export function pageAssets(html: string): string[] {
  const assets: string[] = [];
  const tag = /<(link|script)\b[^>]*>/g;
  for (const [element, name] of html.matchAll(tag)) {
    const attribute = name === "link" ? /\bhref="\/([^"]+)"/ : /\bsrc="\/([^"]+)"/;
    if (name === "link" && !/\brel="stylesheet"/.test(element)) continue;
    const file = element.match(attribute)?.[1];
    if (file) assets.push(`./${file}`);
  }
  return assets;
}

/** The outputs fetched before the console can paint: the page's assets and
 * everything they import statically. Dynamic imports are left out. */
export function firstLoad(meta: Metafile, html: string): string[] {
  const loaded: string[] = [];
  const visit = (output: string) => {
    if (loaded.includes(output)) return;
    loaded.push(output);
    for (const imported of meta.outputs[output]?.imports ?? []) {
      if (imported.kind === "import-statement") visit(imported.path);
    }
  };
  for (const asset of pageAssets(html)) visit(asset);
  return loaded;
}

/** Inputs from a deferred library found in the given outputs. */
export function heavyInFirstLoad(meta: Metafile, outputs: string[]) {
  const found: { library: string; output: string; input: string }[] = [];
  for (const output of outputs) {
    for (const input of Object.keys(meta.outputs[output]?.inputs ?? {})) {
      const match = DEFERRED_LIBRARIES.find(({ pattern }) => pattern.test(input));
      if (match) found.push({ library: match.library, output, input });
    }
  }
  return found;
}

/** Stylesheets the build wrote that the page does not load. Code-split
 * chunks do not load their own CSS, so such a stylesheet's rules would
 * never apply. */
export function unloadedStyles(meta: Metafile, outputs: string[]): string[] {
  return Object.keys(meta.outputs).filter(
    (output) => output.endsWith(".css") && !outputs.includes(output),
  );
}
