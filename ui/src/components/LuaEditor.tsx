import { StreamLanguage } from "@codemirror/language";
import { lua } from "@codemirror/legacy-modes/mode/lua";
import { lintGutter, setDiagnostics } from "@codemirror/lint";
import { EditorState, Prec } from "@codemirror/state";
import { EditorView, keymap } from "@codemirror/view";
import { basicSetup } from "codemirror";
import { useEffect, useRef } from "react";
import { failureDiagnostics, type ScriptFailure } from "../lib/script-failure.ts";

interface LuaEditorProps {
  value: string;
  /** How the last run of this text failed; its line is marked. */
  failure?: ScriptFailure;
  onChange: (value: string) => void;
  onRun: () => void;
}

/// CodeMirror editor for the Lua console — the CGQL editor's shell with
/// Lua highlighting. A script is not checked while it is typed; the line at
/// which its last run failed is marked.
export function LuaEditor({ value, failure, onChange, onRun }: LuaEditorProps) {
  const hostRef = useRef<HTMLDivElement>(null);
  const viewRef = useRef<EditorView | null>(null);
  const onChangeRef = useRef(onChange);
  const onRunRef = useRef(onRun);
  const initialValueRef = useRef(value);
  onChangeRef.current = onChange;
  onRunRef.current = onRun;

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    const runShortcut = () => {
      onRunRef.current();
      return true;
    };
    const view = new EditorView({
      parent: host,
      state: EditorState.create({
        doc: initialValueRef.current,
        extensions: [
          basicSetup,
          StreamLanguage.define(lua),
          lintGutter(),
          Prec.highest(
            keymap.of([
              { key: "Mod-Enter", run: runShortcut },
              { key: "Ctrl-Enter", run: runShortcut },
            ]),
          ),
          EditorView.lineWrapping,
          EditorView.contentAttributes.of({
            "aria-label": "Lua script",
            autocapitalize: "off",
            spellcheck: "false",
          }),
          EditorView.updateListener.of((update) => {
            if (update.docChanged) onChangeRef.current(update.state.doc.toString());
          }),
          editorTheme,
        ],
      }),
    });
    viewRef.current = view;
    return () => {
      view.destroy();
      viewRef.current = null;
    };
  }, []);

  useEffect(() => {
    const view = viewRef.current;
    if (!view || value === view.state.doc.toString()) return;
    view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: value } });
  }, [value]);

  const { message, line } = failure ?? {};
  useEffect(() => {
    const view = viewRef.current;
    if (!view) return;
    const marks =
      message === undefined ? [] : failureDiagnostics(view.state.doc, { message, line });
    view.dispatch(setDiagnostics(view.state, marks));
  }, [message, line]);

  return <div className="cgql-editor" ref={hostRef} />;
}

const editorTheme = EditorView.theme({
  "&": {
    height: "100%",
    backgroundColor: "#fbfcfb",
    color: "#183f54",
    fontSize: "13px",
  },
  ".cm-content": {
    padding: "14px 0",
    fontFamily: '"SFMono-Regular", Consolas, monospace',
    lineHeight: "1.7",
  },
  ".cm-gutters": {
    borderRight: "1px solid #e2e7e5",
    backgroundColor: "#f5f7f6",
    color: "#8a9693",
  },
  ".cm-activeLine, .cm-activeLineGutter": { backgroundColor: "#eef7f6" },
  ".cm-cursor": { borderLeftColor: "#087f7c" },
  ".cm-selectionBackground, &.cm-focused .cm-selectionBackground": {
    backgroundColor: "#cfe8e5 !important",
  },
  "&.cm-focused": { outline: "none" },
});
