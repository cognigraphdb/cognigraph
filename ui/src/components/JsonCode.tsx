import { memo, useMemo } from "react";
import { jsonView } from "../lib/json-view.ts";

interface JsonCodeProps {
  value: string;
}

const tokenPattern =
  /("(?:\\.|[^"\\])*")(?=\s*:)|("(?:\\.|[^"\\])*")|\b(true|false|null)\b|(-?\d+(?:\.\d+)?)/g;

function highlightLine(line: string) {
  const parts = line.split(tokenPattern).filter((part) => part !== undefined && part !== "");
  let inKeyPosition = true;
  let offset = 0;

  return parts.map((part) => {
    const tokenOffset = line.indexOf(part, offset);
    offset = tokenOffset + part.length;
    let className = "json-punctuation";
    if (part.startsWith('"')) {
      className = inKeyPosition && line.includes(`${part}:`) ? "json-key" : "json-string";
      if (className === "json-key") inKeyPosition = false;
    } else if (/^-?\d/.test(part)) {
      className = "json-number";
    } else if (/^(true|false|null)$/.test(part)) {
      className = "json-literal";
    }
    return (
      <span className={className} key={`${tokenOffset}-${part}`}>
        {part}
      </span>
    );
  });
}

function linesWithOffsets(lines: string[]) {
  let offset = 0;
  return lines.map((line) => {
    const item = { id: `${offset}-${line}`, line };
    offset += line.length + 1;
    return item;
  });
}

function downloadJson(value: string) {
  const url = URL.createObjectURL(new Blob([value], { type: "application/json" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = "result.json";
  link.click();
  URL.revokeObjectURL(url);
}

const count = (value: number) => value.toLocaleString("en-US");

/** Pretty-printed JSON, at most the console's line budget of it. A longer
 * value says how much is not shown and offers the whole value as a file.
 * Memoised on the text, so a parent re-render with the same text is free. */
export const JsonCode = memo(function JsonCode({ value }: JsonCodeProps) {
  const view = useMemo(() => jsonView(value), [value]);
  const lines = useMemo(() => linesWithOffsets(view.lines), [view]);
  return (
    <>
      <ol className="json-code">
        {lines.map(({ id, line }) => (
          <li key={id}>
            <code>{highlightLine(line)}</code>
          </li>
        ))}
      </ol>
      {view.omittedLines > 0 ? (
        <div className="json-budget" role="status">
          <span>
            Showing the first {count(view.lines.length)} of {count(view.totalLines)} lines;{" "}
            {count(view.omittedLines)} more are in the download.
          </span>
          <button
            className="json-budget-download"
            onClick={() => downloadJson(value)}
            type="button"
          >
            Download full JSON
          </button>
        </div>
      ) : null}
    </>
  );
});
