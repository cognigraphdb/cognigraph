import { useCallback, useEffect, useRef, useState } from "react";
import { type CopyOutcome, copyText } from "../lib/clipboard.ts";

export type CopyState = "idle" | CopyOutcome;

/** A copy button's state. A copy that worked shows for `resetMs`; one that
 * did not happen calls `select` (so the value can be copied by hand) and
 * stays reported until the next attempt or `clear`. */
export function useCopy(resetMs: number) {
  const [state, setState] = useState<CopyState>("idle");
  const reset = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(reset.current), []);

  const copy = useCallback(
    async (text: string, select: () => void) => {
      clearTimeout(reset.current);
      const outcome = await copyText(text);
      setState(outcome);
      if (outcome === "copied") {
        reset.current = setTimeout(() => setState("idle"), resetMs);
      } else {
        select();
      }
    },
    [resetMs],
  );

  const clear = useCallback(() => {
    clearTimeout(reset.current);
    setState("idle");
  }, []);

  return { state, copy, clear };
}
