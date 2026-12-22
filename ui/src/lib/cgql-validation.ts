import type { Diagnostic } from "@codemirror/lint";
import { exactNumbersSupported, firstInexactNumber, parseExactJson } from "./exact-json.ts";

/**
 * The request the editor sends to validate a query. It asks the server for
 * the plan and never executes it: an ANALYZE after EXPLAIN is blanked. A query
 * that starts with ANALYZE or repeats it, which the server refuses as typed,
 * gets a local diagnostic instead of a request: prefixing or blanking would
 * turn it into a query that runs.
 */
export type PreparedCgqlValidation =
  { query: string; lineOffset: number } | { diagnostic: Diagnostic };

/** Skips what the CGQL grammar ignores between tokens: spaces, tabs, line ends and `//` comments. */
function skipTrivia(query: string, from: number) {
  let at = from;
  while (at < query.length) {
    const char = query[at];
    if (char === " " || char === "\t" || char === "\n" || char === "\r") {
      at += 1;
    } else if (query.startsWith("//", at)) {
      at += 2;
      while (at < query.length && query[at] !== "\n" && query[at] !== "\r") at += 1;
    } else {
      break;
    }
  }
  return at;
}

// The grammar's keywords: ASCII letters in any case, not followed by an
// identifier character. Without the `u` flag, `i` folds ASCII letters only.
const EXPLAIN = /EXPLAIN(?![A-Za-z0-9_])/iy;
const ANALYZE = /ANALYZE(?![A-Za-z0-9_])/iy;

function keywordAt(query: string, at: number, keyword: RegExp) {
  keyword.lastIndex = at;
  return keyword.test(query);
}

function misplacedAnalyze(from: number, message: string): { diagnostic: Diagnostic } {
  const to = from + "ANALYZE".length;
  return { diagnostic: { from, to, severity: "error", source: "CGQL", message } };
}

export function prepareCgqlValidation(query: string): PreparedCgqlValidation {
  const first = skipTrivia(query, 0);
  if (keywordAt(query, first, ANALYZE)) {
    return misplacedAnalyze(first, "ANALYZE must follow EXPLAIN");
  }
  if (!keywordAt(query, first, EXPLAIN)) return { query: `EXPLAIN\n${query}`, lineOffset: 1 };
  const second = skipTrivia(query, first + "EXPLAIN".length);
  if (!keywordAt(query, second, ANALYZE)) return { query, lineOffset: 0 };
  const end = second + "ANALYZE".length;
  const third = skipTrivia(query, end);
  if (keywordAt(query, third, ANALYZE)) {
    return misplacedAnalyze(third, "ANALYZE may be given only once");
  }
  return {
    query: `${query.slice(0, second)}${" ".repeat(end - second)}${query.slice(end)}`,
    lineOffset: 0,
  };
}

export function diagnosticFromCgqlError(
  query: string,
  errorMessage: string,
  lineOffset: number,
): Diagnostic {
  const message = errorMessage.replace(/^Query execution error:\s*/i, "");
  const parseLocation = /parse error at line (\d+), column (\d+):\s*(.+)$/i.exec(message);
  if (parseLocation) {
    const line = Number(parseLocation[1]) - lineOffset;
    const column = Number(parseLocation[2]);
    const from = offsetAt(query, line, column);
    return diagnostic(query, from, parseLocation[3] ?? message);
  }

  const missingBind = /missing bind variables?:\s*([A-Za-z_][A-Za-z0-9_]*)/i.exec(message);
  if (missingBind) return diagnosticAtTerm(query, `@${missingBind[1] ?? ""}`, message);

  const namedTerm = /(?:identifier|function) `([^`]+)`/i.exec(message);
  if (namedTerm) return diagnosticAtTerm(query, namedTerm[1] ?? "", message);

  return diagnostic(query, 0, message);
}

export function emptyQueryDiagnostic(): Diagnostic {
  return {
    from: 0,
    to: 0,
    severity: "error",
    source: "CGQL",
    message: "Enter a CGQL query",
  };
}

export function unavailableDiagnostic(query: string, message: string): Diagnostic {
  return {
    from: 0,
    to: Math.min(query.length, 1),
    severity: "warning",
    source: "CGQL server",
    message: `Validation unavailable: ${message}`,
  };
}

/** Bind variables keep each number's text as typed (an integer past 2^53,
 * `1.0`), so the request sends the value CGQL will compare. A runtime that
 * cannot keep that text refuses such a number instead of rounding it. */
export function parseBindVariables(
  source: string,
  exactNumbers = exactNumbersSupported(),
): { value: Record<string, unknown> } | { error: string } {
  let value: unknown;
  try {
    value = exactNumbers ? parseExactJson(source) : JSON.parse(source);
  } catch {
    return { error: "Bind variables must be valid JSON" };
  }
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return { error: "Bind variables must be a JSON object" };
  }
  if (!exactNumbers) {
    const inexact = firstInexactNumber(source);
    if (inexact !== undefined) {
      return { error: `Bind variable ${inexact} cannot be sent exactly in this browser` };
    }
  }
  return { value: value as Record<string, unknown> };
}

export function missingBindVariableDiagnostics(
  query: string,
  bindVariables: Record<string, unknown>,
): Diagnostic[] {
  const diagnostics: Diagnostic[] = [];
  const reported = new Set<string>();
  let inString = false;
  let escaped = false;

  for (let index = 0; index < query.length; index += 1) {
    const character = query[index];
    if (inString) {
      if (escaped) escaped = false;
      else if (character === "\\") escaped = true;
      else if (character === '"') inString = false;
      continue;
    }
    if (character === '"') {
      inString = true;
      continue;
    }
    if (character === "`") {
      // A quoted name may hold anything; one with a doubled backtick reads
      // as two names side by side, which is the same to this scan.
      const end = query.indexOf("`", index + 1);
      index = end < 0 ? query.length : end;
      continue;
    }
    if (character === "/" && query[index + 1] === "/") {
      while (index < query.length && query[index] !== "\n") index += 1;
      continue;
    }
    if (character !== "@") continue;
    const match = /^[A-Za-z_][A-Za-z0-9_]*/.exec(query.slice(index + 1));
    const name = match?.[0];
    if (!name || name in bindVariables || reported.has(name)) continue;
    diagnostics.push(diagnostic(query, index, `Missing bind variable: ${name}`, name.length + 1));
    reported.add(name);
    index += name.length;
  }
  return diagnostics;
}

function offsetAt(query: string, line: number, column: number) {
  if (line < 1) return 0;
  const lines = query.split("\n");
  const lineIndex = Math.min(line - 1, lines.length - 1);
  let offset = 0;
  for (let index = 0; index < lineIndex; index += 1) offset += (lines[index]?.length ?? 0) + 1;
  return Math.min(offset + Math.max(column - 1, 0), query.length);
}

function diagnosticAtTerm(query: string, term: string, message: string) {
  const from = query.indexOf(term);
  return diagnostic(query, Math.max(from, 0), message, from >= 0 ? term.length : undefined);
}

function diagnostic(query: string, from: number, message: string, length?: number): Diagnostic {
  const safeFrom = Math.min(Math.max(from, 0), query.length);
  const tokenEnd = query.slice(safeFrom).search(/[\s,()[\]{}]/);
  const inferredLength = tokenEnd > 0 ? tokenEnd : 1;
  return {
    from: safeFrom,
    to: Math.min(query.length, safeFrom + (length ?? inferredLength)),
    severity: "error",
    source: "CGQL",
    message,
  };
}
