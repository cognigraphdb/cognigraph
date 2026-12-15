/** The page to show after reading `page` returned `rows` rows. A page past
 * the end (its rows deleted here or by another client) steps back one page,
 * so the controls never rest on an empty page after the first. */
export function pageAfterRead(page: number, rows: number): number {
  return rows === 0 && page > 1 ? page - 1 : page;
}

/** Resolve an emptied last page before replacing the rows on screen. */
export async function readCollectionPage<T>(
  page: number,
  read: (page: number) => Promise<T[]>,
  active: () => boolean,
) {
  let current = page;
  while (active()) {
    const rows = await read(current);
    if (!active()) return;
    const next = pageAfterRead(current, rows.length);
    if (next === current) return { page: current, rows };
    current = next;
  }
}
