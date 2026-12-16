/** The page to show after reading `page` returned `rows` rows. A page past
 * the end (its rows deleted here or by another client) steps back one page,
 * so the controls never rest on an empty page after the first. */
export function pageAfterRead(page: number, rows: number): number {
  return rows === 0 && page > 1 ? page - 1 : page;
}

export interface PageRows<T> {
  rows: T[];
  hasNext?: boolean;
}

/** A terminal page supplies an exact count. On other pages an earlier
 * catalog read cannot contradict the list's own lookahead. */
export function pageTotal(
  catalog: number | undefined,
  end: number,
  hasNext: boolean | undefined,
): number | undefined {
  if (hasNext === false) return end;
  if (catalog === undefined || catalog < end || (hasNext && catalog === end)) return undefined;
  return catalog;
}

/** Resolve an emptied last page before replacing the rows on screen. */
export async function readCollectionPage<T>(
  page: number,
  read: (page: number) => Promise<PageRows<T>>,
  active: () => boolean,
) {
  let current = page;
  while (active()) {
    const result = await read(current);
    if (!active()) return;
    const next = pageAfterRead(current, result.rows.length);
    if (next === current) return { page: current, ...result };
    current = next;
  }
}
