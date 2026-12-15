import type { GraphDocument } from "../types.ts";

/** Snapshot of what the operator chose when opening the confirmation. */
export interface DeleteTarget {
  readonly collection: string;
  readonly key: string;
  readonly title: string;
}

export function matchesDeleteTarget(
  target: DeleteTarget,
  collection: string,
  selected: GraphDocument | undefined,
): boolean {
  return (
    target.collection === collection &&
    target.key === selected?._key &&
    target.title === selected.title
  );
}

/** The document the inspector shows, and that edit, embed and delete act
 * on: the selected row if it is visible, else the document just created
 * (its read-back, which a search or another page may not contain), else
 * nothing. Never another row in place of the selection. */
export function selectedDocument(
  visible: GraphDocument[],
  selectedKey: string | undefined,
  created: GraphDocument | undefined,
): GraphDocument | undefined {
  if (selectedKey === undefined) return undefined;
  return (
    visible.find((document) => document._key === selectedKey) ??
    (created?._key === selectedKey ? created : undefined)
  );
}

/** The selection to keep when a new page or search result arrives: the
 * current one if it is among the rows or is the document just created,
 * otherwise the first row. */
export function keptSelection(
  current: string | undefined,
  rows: GraphDocument[],
  createdKey: string | undefined,
): string | undefined {
  if (current !== undefined) {
    if (current === createdKey || rows.some((document) => document._key === current)) {
      return current;
    }
  }
  return rows[0]?._key;
}
