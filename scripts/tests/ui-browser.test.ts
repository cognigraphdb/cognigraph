// Isolation guarantees for the browser runner; live behaviour is in ui/e2e.
import { describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { isolatedEnv, plan, storeEnv } from "../ui_browser";

describe("ui_browser", () => {
  test("the server and browser environment excludes user configuration", () => {
    expect(
      isolatedEnv({
        PATH: "/synthetic/bin",
        HOME: "/synthetic/home",
        COGNIGRAPH_NATIVE_PATH: "/must/not/open",
        COGNIGRAPH_AUTH_ENABLED: "false",
        OPENAI_API_KEY: "synthetic",
        ARANGO_PASSWORD: "synthetic",
        UNKNOWN_PROVIDER_KEY: "synthetic",
        CG_UI_TEST_ORIGIN: "https://must-not-contact.invalid",
        NODE_OPTIONS: "--require=/must/not/load",
      }),
    ).toEqual({ PATH: "/synthetic/bin", HOME: "/synthetic/home" });
  });

  test("Community keeps one store file; Enterprise keeps a store per tenant so sign-in can reach two tenants", () => {
    expect(storeEnv("community", "/work")).toEqual({
      COGNIGRAPH_NATIVE_PATH: "/work/store.redb",
    });
    expect(storeEnv("enterprise", "/work")).toEqual({ COGNIGRAPH_DATA_DIR: "/work/tenants" });
  });

  test("a missing production candidate fails before building or starting a server", () => {
    expect(() => plan(["--dist", "/missing-ui-candidate"])).toThrow(
      "Build the production UI first",
    );
  });

  test("an unknown edition is refused", () => {
    expect(() => plan(["--edition", "Community"])).toThrow("--edition must be");
  });

  test("a built candidate selects the requested editions", () => {
    const dir = mkdtempSync(join(tmpdir(), "cg-ui-browser-test-"));
    try {
      mkdirSync(join(dir, "dist"));
      writeFileSync(join(dir, "dist/index.html"), "<!doctype html>");
      const dist = join(dir, "dist");
      expect(plan(["--dist", dist]).editions).toEqual(["community", "enterprise"]);
      expect(plan(["--dist", dist, "--edition", "enterprise"]).editions).toEqual(["enterprise"]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
