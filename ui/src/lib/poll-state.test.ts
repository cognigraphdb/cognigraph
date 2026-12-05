import { describe, expect, test } from "bun:test";
import type { HealthSnapshot } from "../types.ts";
import { settledHealth, settledSession } from "./poll-state.ts";

const online: HealthSnapshot = {
  status: "online",
  service: "cognigraph",
  version: "2.7.114",
  edition: "community",
  database: "ok",
  latencyMs: 4,
};

describe("settledHealth", () => {
  test("keeps the current snapshot when a poll reports the same health", () => {
    expect(settledHealth(online, { ...online })).toBe(online);
  });

  test("takes the poll when any field changed", () => {
    for (const next of [
      { ...online, latencyMs: 5 },
      { ...online, status: "offline" as const },
      { ...online, version: "2.7.115" },
      { ...online, error: "Server unavailable" },
    ]) {
      expect(settledHealth(online, next)).toBe(next);
    }
  });

  test("takes the poll when a field disappears", () => {
    const { edition: _edition, ...next } = online;
    expect(settledHealth(online, next)).toBe(next);
  });
});

describe("settledSession", () => {
  const api = {};
  const value = { user: { username: "admin", tenant: "default" }, edition: "community" };

  test("keeps the current session when the same client verifies the same context", () => {
    const current = { api, value };
    expect(settledSession(current, api, structuredClone(value))).toBe(current);
  });

  test("replaces the session for another client or a changed context", () => {
    const current = { api, value };
    const otherClient = settledSession(current, {}, value);
    expect(otherClient).not.toBe(current);
    const changed = { ...value, user: { ...value.user, username: "other" } };
    expect(settledSession(current, api, changed)).toEqual({ api, value: changed });
  });

  test("creates the session when there was none", () => {
    expect(settledSession(undefined, api, value)).toEqual({ api, value });
  });
});
