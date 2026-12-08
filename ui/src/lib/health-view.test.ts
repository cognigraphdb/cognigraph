import { expect, test } from "bun:test";
import type { HealthSnapshot } from "../types.ts";
import { healthView } from "./health-view.ts";

const online: HealthSnapshot = { status: "online", database: "connected", latencyMs: 2 };

test("a server answering with its database connected is healthy", () => {
  expect(healthView(online)).toEqual({ tone: "ok", label: "Healthy", system: "System healthy" });
});

test("a failed database ping on a reachable server is a warning, not offline", () => {
  expect(healthView({ ...online, database: "disconnected" })).toEqual({
    tone: "warning",
    label: "Database unavailable",
    system: "Database unavailable",
  });
});

test("an unread database state is a warning of its own", () => {
  expect(healthView({ ...online, database: "unknown" }).tone).toBe("warning");
  expect(healthView({ ...online, database: undefined }).label).toBe("Database state unknown");
});

test("offline and checking keep their labels", () => {
  expect(healthView({ status: "offline", error: "down" })).toEqual({
    tone: "offline",
    label: "Offline",
    system: "System offline",
  });
  expect(healthView({ status: "checking" }).tone).toBe("checking");
});
