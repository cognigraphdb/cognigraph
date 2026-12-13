/** The page to show after reading `page` returned `rows` rows. A page past
 * the end (its rows deleted here or by another client) steps back one page,
 * so the controls never rest on an empty page after the first. */
export function pageAfterRead(page: number, rows: number): number {
  return rows === 0 && page > 1 ? page - 1 : page;
}
