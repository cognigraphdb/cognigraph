import type { GraphDocument } from "../types.ts";

/** Snapshot of what the operator chose when opening the confirmation. */
export interface DeleteTarget {
  readonly collection: string;
  readonly key: string;
  readonly title: string;
}

/** One opening of the create dialog. A late answer recognises its own
 * dialog by identity, so it never closes the next one. */
export interface Creation {
  readonly creating: true;
}

export type CollectionDialog = Creation | DeleteTarget;

export function isCreation(dialog: CollectionDialog | null): dialog is Creation {
  return dialog !== null && "creating" in dialog;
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
 * on: the selected row if it is visible, else a read-back by key
 * (a new document or one moved beyond the adjacent pages), else nothing. Never another row in place of the selection. */
export function selectedDocument(
  visible: GraphDocument[],
  selectedKey: string | undefined,
  retained: GraphDocument | undefined,
): GraphDocument | undefined {
  if (selectedKey === undefined) return undefined;
  return (
    visible.find((document) => document._key === selectedKey) ??
    (retained?._key === selectedKey ? retained : undefined)
  );
}

/** The selection to keep when a new page or search result arrives: the
 * current one if it is among the rows, has a retained read-back or is held
 * back until a read confirms it (`unsettled`), otherwise the first row. */
export function keptSelection(
  current: string | undefined,
  rows: GraphDocument[],
  retainedKey: string | undefined,
  unsettled?: ReadonlySet<string>,
): string | undefined {
  if (current !== undefined) {
    if (
      current === retainedKey ||
      unsettled?.has(current) ||
      rows.some((document) => document._key === current)
    ) {
      return current;
    }
  }
  return rows[0]?._key;
}
