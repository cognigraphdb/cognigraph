import type { GraphDocument } from "../types.ts";

/**
 * What acknowledged writes left under each key: the stored document, or null
 * when the document was deleted. A later write of a key takes the place of
 * the earlier one, so a superseded version is not kept.
 */
export type AcknowledgedWrites = ReadonlyMap<string, GraphDocument | null>;

/** Rows read before the writes, as they are after them. A written document
 * changes the rows that show it; it is never added to them. */
export function withWrites(rows: GraphDocument[], writes: AcknowledgedWrites): GraphDocument[] {
  return rows.flatMap((row) => {
    const written = writes.get(row._key);
    if (written === undefined) return [row];
    return written === null ? [] : [written];
  });
}
