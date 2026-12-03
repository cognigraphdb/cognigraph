import { EditorState, Transaction } from "@codemirror/state";

/// Workaround for @codemirror/view 6.44.0–6.44.2 (CG-201).
///
/// On the first edit after the console loads, replacing a selection that runs
/// to the end of the document by typing or pasting arrives as one
/// `input.type` change whose inserted text carries an extra trailing line
/// break that the user never entered ("RETURN 1" becomes "RETURN 1\n").
/// 6.43.15 does not do this. Enter goes through the keymap (`input`) and a
/// clipboard paste is `input.paste`, so neither is affected; only a DOM text
/// insertion that replaces through the end of the document and ends in "\n"
/// loses that final "\n". Remove this once an upstream release passes the
/// browser editor regression without it.
export const dropSpuriousTrailingBreak = EditorState.transactionFilter.of((transaction) => {
  if (!transaction.docChanged || transaction.annotation(Transaction.userEvent) !== "input.type") {
    return transaction;
  }
  const endOfDocument = transaction.startState.doc.length;
  let spurious: { from: number; to: number; insert: string } | null = null;
  let changeCount = 0;
  transaction.changes.iterChanges((fromA, toA, _fromB, _toB, inserted) => {
    changeCount += 1;
    const text = inserted.toString();
    if (toA === endOfDocument && toA > fromA && text.length > 1 && text.endsWith("\n")) {
      spurious = { from: fromA, to: toA, insert: text.slice(0, -1) };
    }
  });
  if (changeCount !== 1 || spurious === null) return transaction;
  const change: { from: number; to: number; insert: string } = spurious;
  return {
    changes: change,
    selection: { anchor: change.from + change.insert.length },
    annotations: Transaction.userEvent.of("input.type"),
    scrollIntoView: transaction.scrollIntoView,
  };
});
