/** What the collection table says about the rows it shows. */
export function collectionStatus({
  unreachable,
  busy,
  failed,
  pageUnavailable,
  summary,
}: {
  /** The last health check found the server unreachable, so no list or
   * search request was sent for this view. */
  unreachable: boolean;
  busy: boolean;
  /** A request for this view failed. */
  failed: boolean;
  /** The plain collection page (not a search) failed to load. */
  pageUnavailable: boolean;
  /** The view's own summary of the rows it shows. */
  summary: string;
}): { summary: string; empty: string } {
  if (unreachable) {
    return {
      summary: "Server unreachable",
      empty: "Not loaded: the server is unreachable. Use Check connection above.",
    };
  }
  if (busy) return { summary: "Loading documents…", empty: "Loading documents…" };
  return {
    summary: pageUnavailable ? "Collection page unavailable" : summary,
    empty: failed
      ? "The request failed. Use Retry above to load this view."
      : "Change or reset the filters, or browse another collection page.",
  };
}

/** The notice shown while the server is unreachable. */
export const UNREACHABLE_NOTICE =
  "The server did not answer the last health check, so this view is not loaded or refreshed until it does.";
