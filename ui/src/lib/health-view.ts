import type { HealthSnapshot } from "../types.ts";

export type HealthTone = "ok" | "warning" | "offline" | "checking";

/** How the shell shows a health snapshot. A server that answers while its
 * database ping fails is reachable, so it is a warning, not offline. */
export function healthView(health: HealthSnapshot): {
  tone: HealthTone;
  label: string;
  system: string;
} {
  if (health.status === "checking") {
    return { tone: "checking", label: "Checking", system: "Checking system" };
  }
  if (health.status === "offline") {
    return { tone: "offline", label: "Offline", system: "System offline" };
  }
  if (health.database === "connected") {
    return { tone: "ok", label: "Healthy", system: "System healthy" };
  }
  const label =
    health.database === "disconnected" ? "Database unavailable" : "Database state unknown";
  return { tone: "warning", label, system: label };
}
