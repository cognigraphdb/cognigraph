import type { Diagnostic } from "@codemirror/lint";
import type { Text } from "@codemirror/state";
import { ApiError } from "../api/client.ts";
import type { RequestResult } from "./request-result.ts";

/** Where a script failed, as the server reports it. */
export interface ScriptFailure {
  message: string;
  line?: number;
  traceback?: string;
}

export function scriptFailure(state: RequestResult<unknown>): ScriptFailure | undefined {
  if (state.status !== "error" || !(state.cause instanceof ApiError)) return undefined;
  const { message, line, traceback } = state.cause;
  return { message, line, traceback };
}

/** The mark on the failing line, or none when the failure names no line of
 * this text. */
export function failureDiagnostics(text: Text, failure?: ScriptFailure): Diagnostic[] {
  const line = failure?.line;
  if (!failure || line === undefined || line < 1 || line > text.lines) return [];
  const { from, to } = text.line(line);
  return [{ from, to, severity: "error", message: failure.message }];
}
