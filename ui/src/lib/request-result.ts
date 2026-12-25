export type RequestResult<T> =
  | { status: "idle" | "pending" }
  | { status: "success"; data: T; elapsed: number }
  | { status: "error"; error: string; elapsed: number; cause?: unknown };

// A result belongs to one input scope and one execution within that scope.
// Starting again clears the previous result; only the latest owner can publish.
// Each run's work gets a signal that aborts when a newer run starts, the
// result is invalidated or the run is cancelled. Reads pass it to the client;
// writes ignore it, so they are never cut short.
export function createRequestResult<T>() {
  let state: RequestResult<T> = { status: "idle" };
  let revision = 0;
  let inFlight: AbortController | undefined;
  let startedAt = 0;
  const release = () => {
    inFlight?.abort();
    inFlight = undefined;
  };
  const listeners = new Set<() => void>();
  const publish = (next: RequestResult<T>) => {
    state = next;
    for (const listener of listeners) listener();
  };
  return {
    getSnapshot: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    invalidate() {
      revision += 1;
      release();
      publish({ status: "idle" });
    },
    cancel() {
      if (!inFlight) return;
      revision += 1;
      release();
      publish({
        status: "error",
        error: "Cancelled",
        elapsed: Math.round(performance.now() - startedAt),
      });
    },
    async run(work: (signal: AbortSignal) => Promise<T>, onSuccess?: (data: T) => void) {
      release();
      const owner = ++revision;
      const controller = new AbortController();
      inFlight = controller;
      startedAt = performance.now();
      const started = performance.now();
      publish({ status: "pending" });
      try {
        const data = await work(controller.signal);
        if (owner !== revision) return;
        publish({ status: "success", data, elapsed: Math.round(performance.now() - started) });
        if (owner === revision) onSuccess?.(data);
      } catch (error) {
        if (owner !== revision) return;
        publish({
          status: "error",
          error: error instanceof Error ? error.message : "Request failed",
          elapsed: Math.round(performance.now() - started),
          cause: error,
        });
      } finally {
        if (inFlight === controller) inFlight = undefined;
      }
    },
  };
}
