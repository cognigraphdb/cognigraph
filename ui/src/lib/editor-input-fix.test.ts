import { describe, expect, test } from "bun:test";
import { EditorState, Transaction } from "@codemirror/state";
import { dropSpuriousTrailingBreak } from "./editor-input-fix.ts";

const initial = "FOR d IN documents\n  SORT d.updatedAt DESC\n  LIMIT 25\n  RETURN d";

function apply(
  doc: string,
  change: { from: number; to: number; insert: string },
  userEvent: string,
): string {
  const state = EditorState.create({ doc, extensions: [dropSpuriousTrailingBreak] });
  return state
    .update({ changes: change, annotations: Transaction.userEvent.of(userEvent) })
    .state.doc.toString();
}

describe("CodeMirror 6.44 trailing line break workaround", () => {
  test("drops the break added when typed text replaces through the end", () => {
    const to = initial.length;
    expect(apply(initial, { from: 0, to, insert: "RETURN 1\n" }, "input.type")).toBe("RETURN 1");
    expect(apply(initial, { from: 0, to, insert: "R\n" }, "input.type")).toBe("R");
  });

  test("keeps line breaks the user entered", () => {
    const to = initial.length;
    // Enter and clipboard pastes carry other user events.
    expect(apply(initial, { from: 0, to, insert: "RETURN 1\n" }, "input")).toBe("RETURN 1\n");
    expect(apply(initial, { from: 0, to, insert: "RETURN 1\n" }, "input.paste")).toBe("RETURN 1\n");
    // Typing at the end without replacing anything.
    expect(apply(initial, { from: to, to, insert: "\n" }, "input.type")).toBe(`${initial}\n`);
    // A replacement that stops before the end of the document.
    expect(apply(initial, { from: 0, to: 18, insert: "FOR x IN y\n" }, "input.type")).toBe(
      initial.replace("FOR d IN documents", "FOR x IN y\n"),
    );
  });
});
