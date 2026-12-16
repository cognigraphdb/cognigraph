import { defineConfig } from "@playwright/test";

const origin = process.env.CG_UI_TEST_ORIGIN;
const edition = process.env.CG_UI_TEST_EDITION;
if (!origin || !["community", "enterprise"].includes(edition ?? "")) {
  throw new Error("Use task ui-browser to start disposable APIs.");
}
if (new URL(origin).hostname !== "127.0.0.1") {
  throw new Error("Browser regressions require an isolated loopback server.");
}

export default defineConfig({
  testDir: "./e2e",
  fullyParallel: false,
  workers: 1,
  retries: 0,
  maxFailures: 1,
  forbidOnly: true,
  timeout: 30_000,
  // The whole suite, on one worker: 145 s on a development machine, and CI
  // takes up to 1.8 times as long for the same checks. The limit is at least
  // twice that, so that a slow runner finishes and a hung run still ends.
  globalTimeout: 600_000,
  expect: { timeout: 8_000 },
  outputDir: `./test-results/${edition}/artifacts`,
  reporter: [["list"], ["json", { outputFile: `./test-results/${edition}/results.json` }]],
  use: {
    browserName: "chromium",
    baseURL: origin,
    viewport: { width: 1280, height: 800 },
    actionTimeout: 8_000,
    screenshot: "only-on-failure",
    // Traces can contain login credentials and bearer headers.
    trace: "off",
    video: "off",
  },
});
