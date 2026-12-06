// Copying to the system clipboard. Browsers expose `navigator.clipboard`
// only on a secure origin (HTTPS or localhost), and `writeText` rejects when
// the browser refuses the write. A console reached as `http://host:port` on
// a network name therefore cannot copy: the caller selects the value instead
// and says so, and never reports a copy that did not happen.

export type CopyOutcome = "copied" | "unavailable" | "failed";

interface ClipboardWriter {
  writeText(text: string): Promise<void>;
}

/** Writes `text` to the clipboard and reports what happened. */
export async function copyText(
  text: string,
  clipboard: ClipboardWriter | undefined = globalThis.navigator?.clipboard,
): Promise<CopyOutcome> {
  if (typeof clipboard?.writeText !== "function") return "unavailable";
  try {
    await clipboard.writeText(text);
    return "copied";
  } catch {
    return "failed";
  }
}

/** What to tell the user after a copy that did not happen; `what` names the
 * value ("token", "key"), which the caller has selected. */
export function copyFailure(outcome: Exclude<CopyOutcome, "copied">, what: string): string {
  const reason =
    outcome === "unavailable"
      ? "This browser copies only from pages served over HTTPS or from localhost."
      : "The browser refused the copy.";
  return `${reason} The ${what} is selected: press Ctrl+C (⌘C on a Mac) to copy it.`;
}

/** Selects the text of `element` so the user can copy it by hand. */
export function selectText(element: Element | null) {
  const selection = globalThis.getSelection?.();
  if (!element || !selection) return;
  const range = element.ownerDocument.createRange();
  range.selectNodeContents(element);
  selection.removeAllRanges();
  selection.addRange(range);
}
