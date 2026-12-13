import { describe, expect, test } from "bun:test";
import { pageAfterRead } from "./collection-paging.ts";

describe("pageAfterRead", () => {
  test("an emptied page after the first steps back one page", () => {
    expect(pageAfterRead(3, 0)).toBe(2);
    expect(pageAfterRead(2, 0)).toBe(1);
  });

  test("a page with rows, or the first page, stays", () => {
    expect(pageAfterRead(3, 1)).toBe(3);
    expect(pageAfterRead(1, 0)).toBe(1);
    expect(pageAfterRead(1, 25)).toBe(1);
  });
});
