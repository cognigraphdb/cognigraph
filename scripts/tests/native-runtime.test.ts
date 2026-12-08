// The Native runtime harness and the release qualification share their storage modes.
import { describe, expect, test } from "bun:test";
import { close, MODES } from "../../docs/verification/harnesses/native-runtime-http";
import { MODES as QUALIFIED } from "../native_ci";

describe("native runtime harness", () => {
  test("runs exactly the storage modes the release qualification requires", () => {
    expect(MODES).toEqual(QUALIFIED);
  });

  test("a score is close within a relative 1e-9 or an absolute 1e-12", () => {
    expect(close(0.72 + 5e-10, 0.72)).toBe(true);
    expect(close(0.72 + 2e-9, 0.72)).toBe(false);
    expect(close(1e-13, 0)).toBe(true);
    expect(close(2e-12, 0)).toBe(false);
  });
});
