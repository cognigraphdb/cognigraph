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

export type ConfirmRead = (key: string) => Promise<void>;

/** How long a page or search result waits for its confirmation reads before
 * it shows the rows they do not dispute. A read of one key can take up to the
 * request timeout; the rest of the result does not wait that long. */
export const CONFIRMATION_WAIT_MS = 1000;

/** One page or search in flight. A write receipt supersedes a late result.
 * An exact read that completed meanwhile may itself be older than that result.
 * Resolve only disagreements, before making the late result actionable. */
export class OverlappingWrites {
  readonly rows = new Map<string, GraphDocument | null>();
  private readonly reads = new Map<string, ConfirmRead>();
  /** Reads recorded while `reconcile` waits for its confirmations. */
  private landed?: Set<string>;
  /** Keys whose confirmation was asked for and has not landed. */
  private readonly asked = new Set<string>();
  /** Keys another answer said were stored in a version not read yet. */
  private readonly disputed = new Set<string>();
  /** Keys whose confirmation the current round asked for: their own read
   * lands among `landed` and settles them. */
  private confirming?: ReadonlySet<string>;
  /** Keys whose confirmation read has not finished, whatever landed since. */
  private readonly outstanding = new Set<string>();

  record(key: string, value: GraphDocument | null, confirm?: ConfirmRead) {
    this.rows.set(key, value);
    this.asked.delete(key);
    this.disputed.delete(key);
    if (confirm) {
      this.reads.set(key, confirm);
      this.landed?.add(key);
    } else this.reads.delete(key);
  }

  needsConfirmation(key: string) {
    return this.reads.has(key);
  }

  /** An answer such as a conflict said the document is stored in a version
   * not read yet. Whatever the result says of the key, confirm it. */
  dispute(key: string, confirm: ConfirmRead) {
    this.disputed.add(key);
    this.reads.set(key, confirm);
    this.landed?.add(key);
  }

  /** A fresh read of the key was asked for and recorded nothing: the version
   * recorded before it is not known to be newer than the result. */
  unconfirmed(key: string) {
    return this.asked.has(key);
  }

  /** The keys a confirmation is still to settle: its read is out or recorded
   * nothing, another answer disputed the key, or it was read again while the
   * confirmations were out. */
  unsettled(): ReadonlySet<string> {
    const again = [...(this.landed ?? [])].filter((key) => !this.confirming?.has(key));
    return new Set([...this.outstanding, ...this.asked, ...this.disputed, ...again]);
  }

  /** Confirms the keys on which the result and the reads recorded meanwhile
   * disagree. If that takes longer than `CONFIRMATION_WAIT_MS`, `early` is
   * called once with the keys still unsettled, so the rest can be shown. */
  async reconcile(
    rows: GraphDocument[],
    missing?: string[],
    disputedKey?: string,
    confirmDispute?: ConfirmRead,
    early?: (unsettled: ReadonlySet<string>) => void,
  ) {
    const timer = early
      ? setTimeout(() => early(this.unsettled()), CONFIRMATION_WAIT_MS)
      : undefined;
    try {
      await this.confirmDisagreements(rows, missing, disputedKey, confirmDispute);
    } finally {
      clearTimeout(timer);
      this.confirming = undefined;
    }
  }

  private async confirmDisagreements(
    rows: GraphDocument[],
    missing?: string[],
    disputedKey?: string,
    confirmDispute?: ConfirmRead,
  ) {
    let checks: Promise<void>[] = [];
    // A direct save/delete supersedes both branches. An overlapping lookup
    // needs just one confirmation, even when both branches also disagree.
    const confirmed = new Set<string>();
    this.confirming = confirmed;
    if (disputedKey && confirmDispute && !this.rows.has(disputedKey)) {
      this.asked.add(disputedKey);
      checks.push(this.ask(disputedKey, confirmDispute));
      confirmed.add(disputedKey);
    }
    let compare: string[] = [...this.reads.keys()];
    for (let first = true; ; first = false) {
      for (const key of compare) {
        const confirm = this.reads.get(key);
        if (!confirm || confirmed.has(key)) continue;
        const row = rows.find((doc) => doc._key === key);
        const prior = this.rows.get(key);
        // The exact and text branches can themselves disagree.
        if (
          this.disputed.delete(key) ||
          (first && key === disputedKey) ||
          (prior && missing?.includes(key)) ||
          (row && JSON.stringify(prior?.raw) !== JSON.stringify(row.raw))
        ) {
          this.asked.add(key);
          checks.push(this.ask(key, confirm));
          confirmed.add(key);
        }
      }
      // A read that lands during the wait may be older than the result too.
      // A key's own confirmation is the newest read of it: not compared again.
      const landed = new Set<string>();
      this.landed = landed;
      try {
        await Promise.all(checks);
      } finally {
        if (this.landed === landed) this.landed = undefined;
      }
      compare = [...landed].filter((key) => !confirmed.has(key));
      if (compare.length === 0) return;
      checks = [];
      confirmed.clear();
    }
  }

  private ask(key: string, confirm: ConfirmRead) {
    this.outstanding.add(key);
    return confirm(key).finally(() => this.outstanding.delete(key));
  }

  clear() {
    this.rows.clear();
    this.outstanding.clear();
    this.reads.clear();
    this.asked.clear();
    this.disputed.clear();
  }
}
