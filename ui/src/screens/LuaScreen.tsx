import { CircleNotch, Play } from "@phosphor-icons/react";
import { Button, Form, Input, Tag } from "antd";
import { useMemo, useState } from "react";
import type { CogniGraphApi } from "../api/client.ts";
import { useAccess } from "../components/AccessBoundary.tsx";
import { JsonResult } from "../components/JsonResult.tsx";
import { LuaEditor } from "../components/LuaEditor.tsx";
import { PageHeader } from "../components/PageHeader.tsx";
import { RequestFeedback } from "../components/RequestFeedback.tsx";
import { useExecution } from "../hooks/useExecution.ts";
import { useRequestResult } from "../hooks/useRequestResult.ts";
import { parseJsonInput } from "../lib/exact-json.ts";
import { scriptFailure } from "../lib/script-failure.ts";
import type { Notify } from "../types.ts";

interface LuaScreenProps {
  api: CogniGraphApi;
  notify: Notify;
}

const defaultScript = `-- Sandboxed Lua with the graph API: no filesystem, network, or OS.
-- graph.query() speaks the backend's language (CGQL on native).
return { backend = graph.backend, language = graph.query_language }`;

/// Canned starting points; each replaces the editor content and the
/// parameters.
const snippets: Array<{ label: string; script: string; params?: string }> = [
  {
    label: "Backend info",
    script: defaultScript,
  },
  {
    label: "Find documents",
    script: `-- First 5 documents of a collection.
return graph.find_documents("documents", { limit = 5 })`,
  },
  {
    label: "Run a query",
    script: `-- graph.query() runs CGQL on the native backend.
return graph.query("FOR d IN documents LIMIT 3 RETURN { key: d._key, title: d.title }")`,
  },
  {
    label: "Use parameters",
    script: `-- Values arrive in params; none is spliced into the script or the query.
return graph.query("FOR d IN documents FILTER d._key == @key RETURN d", params)`,
    params: '{ "key": "some-key" }',
  },
  {
    label: "Traverse",
    script: `-- Multi-hop neighborhood from a vertex.
return graph.traverse(params.start, {
  edge_collection = "document_relations",
  direction = "outbound",
  max_depth = 2,
})`,
    params: '{ "start": "documents/some-key" }',
  },
];

export function LuaScreen({ api, notify }: LuaScreenProps) {
  const { luaWrite } = useAccess();
  const [script, setScript] = useState(defaultScript);
  const [params, setParams] = useState("{}");
  const parsed = useMemo(
    () => parseJsonInput(params.trim() || "{}", "Parameters", "Parameter"),
    [params],
  );
  const { state: result, run: runResult } = useRequestResult<unknown>(
    api,
    JSON.stringify([script, params]),
  );
  const failure = scriptFailure(result);
  const { running, execute } = useExecution(api);
  const elapsed = "elapsed" in result ? result.elapsed : undefined;

  const run = () =>
    execute(() =>
      runResult(
        async () => {
          if ("error" in parsed) throw new Error(parsed.error);
          // The result is shown as JSON: numbers keep the server's text.
          return api.postExact("/lua/execute", { script, params: parsed.value });
        },
        () => notify("Script completed"),
      ),
    );

  return (
    <main className="page-workspace no-scroll">
      <PageHeader
        description={
          luaWrite
            ? "Run sandboxed Lua with read and write access to your tenant. Execution is instruction-limited; filesystem, network and OS access are unavailable."
            : "Run read-only sandboxed Lua against your tenant. This session cannot mutate data through Lua. Execution is instruction-limited."
        }
        eyebrow="Developer tools / scripting"
        title="Lua console"
      />
      <div className="split-console">
        <Form className="console-card query-editor" onFinish={() => void run()}>
          <div className="card-heading compact-heading">
            <h2>Script</h2>
            {elapsed !== undefined ? <Tag>{elapsed} ms</Tag> : null}
          </div>
          <LuaEditor
            failure={failure}
            onChange={setScript}
            onRun={() => void run()}
            value={script}
          />
          <div className="editor-hint">
            <span>graph API: query · find_documents · traverse · neighbors · …</span>
            <kbd>⌘ Enter or Ctrl Enter</kbd>
          </div>
          <Form.Item
            className="bind-vars"
            colon={false}
            help={"error" in parsed ? parsed.error : undefined}
            htmlFor="lua-params"
            label="Parameters"
            validateStatus={"error" in parsed ? "error" : undefined}
          >
            <Input.TextArea
              id="lua-params"
              onChange={(event) => setParams(event.target.value)}
              spellCheck={false}
              status={"error" in parsed ? "error" : undefined}
              value={params}
            />
          </Form.Item>
          <Button
            className="run-button"
            disabled={running}
            icon={
              running ? (
                <CircleNotch className="cg-spin" weight="bold" />
              ) : (
                <Play aria-hidden="true" size={17} weight="fill" />
              )
            }
            htmlType="submit"
            type="primary"
          >
            {running ? "Running…" : "Run script"}
          </Button>
          <div className="query-history">
            <span>Snippets</span>
            {snippets.map((snippet) => (
              <Button
                key={snippet.label}
                onClick={() => {
                  setScript(snippet.script);
                  setParams(snippet.params ?? "{}");
                }}
                size="small"
              >
                {snippet.label}
              </Button>
            ))}
          </div>
        </Form>
        <section className="console-card result-panel">
          <div className="card-heading compact-heading">
            <h2>Result</h2>
          </div>
          <div className="result-body">
            <RequestFeedback state={result} waiting={running} />
            {failure?.traceback ? (
              <pre aria-label="Traceback" className="script-traceback">
                {failure.traceback}
              </pre>
            ) : null}
            {result.status === "success" ? <JsonResult value={result.data} /> : null}
          </div>
        </section>
      </div>
    </main>
  );
}
