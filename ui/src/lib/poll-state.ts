import type { HealthSnapshot } from "../types.ts";

// Background polls replace state only when the answer changed. Equal state
// keeps its identity, so React skips the render and the visible screen,
// with any large result on it, is left alone.

/** The snapshot to keep after a health poll returned `next`. */
export function settledHealth(current: HealthSnapshot, next: HealthSnapshot): HealthSnapshot {
  return sameJson(current, next) ? current : next;
}

/** The verified session to keep after `api` verified `value`. */
export function settledSession<Api, Value>(
  current: { api: Api; value: Value } | undefined,
  api: Api,
  value: Value,
): { api: Api; value: Value } {
  return current?.api === api && sameJson(current.value, value) ? current : { api, value };
}

function sameJson(left: unknown, right: unknown): boolean {
  return JSON.stringify(left) === JSON.stringify(right);
}
