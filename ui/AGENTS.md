# CogniGraph UI Instructions

These instructions apply to `ui/` and extend the [root instructions](../AGENTS.md).
Planned work is in the UI tracker, `docs/private/ui/TODO.md`. Design rationale
and dated runtime findings are in the management-UI decision record under
`docs/private/decisions/`.

For UI implementation or a UI/UX audit, follow the
[CogniGraph UI QA skill](../.agents/skills/cognigraph-ui-qa/SKILL.md). It provides
scoped console journeys, measured layout checks and a browser-evidence format;
use the sections relevant to the requested change.

## Development And Verification

- Use Bun for package management, the native HTML development server and the
  production bundler. Do not add Vite. Commands below run from `ui/` and are
  defined in [package.json](package.json).
- For initial setup, use `bun install --frozen-lockfile`. Preserve `bun.lock`
  during routine work. When dependencies change, prefer current stable releases,
  review compatibility, update the lockfile and verify the affected behavior.
- Start development with `bun run dev`. For UI implementation or runtime
  verification, run the required local UI/API servers yourself and open the
  browser preview. Reuse a suitable existing server when available; do not hand
  server-start instructions to the user when you can perform the work.
- For UI source, dependency or build changes, finish with:

```sh
bun run check
bun test
bun run build
```

- `check` runs Bun's own linter, formatter and type checker (`bun lint`,
  `bun fmt --check`, `bun check`; Bun 1.5 or later), with their settings in
  `bunfig.toml`. A lint warning fails it. `bun run check:fix` applies lint
  fixes and formatting; inspect its diff and rerun the checks. Preserve
  unrelated work.
- Verify changed interactions against the real API in the browser, including
  relevant loading, empty, error and authorization states. Check browser console
  and network errors, keyboard operation and affected responsive layouts.
- When changing routing, assets or API-origin configuration, also verify the
  production build served by Rust with `COGNIGRAPH_UI_DIST`: direct page loads,
  refreshes, login redirects and API calls must work at the configured origin.
- Record raw browser evidence in a dated package under the optional private
  `../../evidence/runs/` checkout or an explicit external capture directory. Write
  the reviewed summary into the relevant ticket or change record under
  `docs/private/`; nothing from a run goes into the public tree.
  State which environments and flows were
  actually checked; dated audit results do not verify a newer build.
- Instruction/documentation-only edits use the root documentation checks.
  They do not require starting servers or rerunning the UI/Rust suites unless
  runnable behavior changes. Changes to Rust also require the root Rust gates.
- CI and every pre-push gate also execute the deterministic Chromium suite
  against disposable Community/Enterprise APIs. Setup and commands are in
  `docs/private/operations/ui-testing.md`.
  Extend `e2e/` for relevant regressions; keep provider calls and research
  holdouts outside routine browser coverage. Bun unit discovery stays in `src/`.

## Visual Direction And Components

- Use [BrandMark](src/components/BrandMark.tsx) for product branding. Its bundled
  [SVG](src/assets/cognigraph-mark.svg) is a copy of the cleaned
  product master mark, preserving its geometry
  and square viewBox. Color it through CSS for its surface; keep
  the mark centered when the sidebar wordmark is hidden. Builds must not depend
  on the sibling product-docs checkout.
- Preserve the restrained database-console layout: dark sidebar, light document
  table and right-side JSON inspector. The current [theme](src/antd-theme.ts)
  and [styles](src/styles/) define the implemented tokens and layout. Historical
  screenshots are private; inspect the running console when they are unavailable.
- Before substantial visual changes with an unclear source, use Product Design's
  `get-context` workflow when available. Otherwise inspect the current screen,
  relevant references and theme, and clarify only missing goals or design input.
  Do not block routine work on an unavailable plugin.
- When the user selects a mock, use it as the visual reference for layout,
  component anatomy, density, spacing, typography and hierarchy. Keep displayed
  data and available actions consistent with actual server capabilities.
  Record durable UI-specific design decisions in this `ui/AGENTS.md`.
- Reuse Ant Design management controls, Phosphor icons and
  [CogniGraphProvider](src/components/CogniGraphProvider.tsx). Keep CodeMirror for
  editors and AntV G6 for the graph canvas; follow their existing integrations.
- Reuse shared CSS tokens and base classes, including `--workspace-pad`,
  `workspace-header-base`, `empty-state-base`, `actions-row-base` and `chip-base`.
  Use [ErrorAlert](src/components/ErrorAlert.tsx) for inline errors and the
  existing `notify()` interface for toasts.
- Follow the root modularity convention: target coherent source/test files of
  roughly 300–400 lines and split by responsibility, not an arbitrary line count.

## API, Sessions And Routing

- Use the [central API client](src/api/client.ts). It adds `/api` to application
  paths; operational routes such as `/health` and `/metrics` remain at the root.
  Follow the [OpenAPI contract](../crates/cognigraph-server/openapi.yaml).
- Build screens around functional endpoints. Show role, tenant and backend
  limitations honestly; hidden or disabled controls do not replace server-side
  authorization. Do not present mock success as a completed server operation.
- Keep the API URL, bearer token and session identity scoped to the browser
  session through the existing `sessionStorage` handling in [App.tsx](src/App.tsx).
  Clear authentication state on logout and a token-bearing request's 401.
  Do not put credentials in URLs, logs, source, `localStorage` or repository files.
- Give each page a copyable React Router path. Use `NavLink`/`useNavigate`, with
  safe navigation identifiers and filters in path/query parameters so direct
  links, refresh and back/forward navigation work. Keep sensitive payloads and
  transient form/dialog state out of URLs; component state is appropriate for
  transient UI state.
- Snapshot import/restore must remain disabled until the flow provides a file
  preview, impact summary and explicit user confirmation. Preserve confirmation for existing destructive actions.

## Compatibility Workarounds

These preserve behavior observed in the July runtime findings.
Treat them as compatibility constraints; remove one only after reproducing its
scenario successfully on the replacement dependency/bundler versions.

- Mount/unmount Ant Design Modals conditionally (`{open ? <Dialog/> : null}`
  with constant `open` inside the dialog). Toggling `open` on a mounted Modal
  previously hung transitions in the Bun dev bundle. Preserve the theme's
  disabled motion and related CSS guards until their regressions are verified.
- Do not combine a custom Button `icon` with Ant Design's `loading` prop;
  that combination triggered bundled-icon warnings. Swap the icon manually,
  for example `icon={busy ? <CircleNotch/> : <RealIcon/>}`.

## Tracking

- Keep planned UI work in `docs/private/ui/TODO.md`. Record defects in the shared
  ticket registry (`bun scripts/issue.ts new`) and name them in the tracker
  when relevant; avoid a second independent defect list.
- Tick completed items in the commit that lands the work. Git blame identifies
  that commit; add inline hashes only when referring to already-existing commits.
  Do not try to embed a commit's own hash in itself.
