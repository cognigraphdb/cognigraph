/** Lines of JSON the console renders for one result. The rest of a larger
 * result is offered as a download: every rendered line costs DOM nodes, and
 * a read without a row limit can return hundreds of thousands of lines. */
export const JSON_LINE_BUDGET = 1_000;

export interface JsonView {
  /** The first lines of the text, at most the budget (and at least one). */
  lines: string[];
  /** Lines in the whole text, as `text.split("\n")` would count them. */
  totalLines: number;
  omittedLines: number;
}

/** The first `budget` lines of `text` and how many were left out, without
 * splitting the whole text. */
export function jsonView(text: string, budget = JSON_LINE_BUDGET): JsonView {
  const shown = Math.max(1, budget);
  const lines: string[] = [];
  let start = 0;
  while (lines.length < shown) {
    const end = text.indexOf("\n", start);
    if (end === -1) {
      lines.push(text.slice(start));
      return { lines, totalLines: lines.length, omittedLines: 0 };
    }
    lines.push(text.slice(start, end));
    start = end + 1;
  }
  let omittedLines = 1;
  for (let end = text.indexOf("\n", start); end !== -1; end = text.indexOf("\n", end + 1)) {
    omittedLines += 1;
  }
  return { lines, totalLines: lines.length + omittedLines, omittedLines };
}
