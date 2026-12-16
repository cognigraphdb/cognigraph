import { describe, expect, test } from "bun:test";
import { pageAfterRead, pageTotal, readCollectionPage } from "./collection-paging.ts";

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

test("an offset correction returns the surviving page and its rows together", async () => {
  const reads: number[] = [];
  const result = await readCollectionPage(
    3,
    async (page) => {
      reads.push(page);
      return { rows: page === 1 ? ["last"] : [], hasNext: false };
    },
    () => true,
  );
  expect(result).toEqual({ page: 1, rows: ["last"], hasNext: false });
  expect(reads).toEqual([3, 2, 1]);
});

test("leaving the page stops offset correction even when the answer was empty", async () => {
  const reads: number[] = [];
  let active = true;
  const result = await readCollectionPage(
    2,
    async (page) => {
      reads.push(page);
      active = false;
      return { rows: [] };
    },
    () => active,
  );
  expect(result).toBeUndefined();
  expect(reads).toEqual([2]);
});

test("the list lookahead takes precedence over contradictory catalog totals", () => {
  expect(pageTotal(24, 25, true)).toBeUndefined();
  expect(pageTotal(25, 25, true)).toBeUndefined();
  expect(pageTotal(26, 25, true)).toBe(26);
  expect(pageTotal(24, 26, false)).toBe(26);
  expect(pageTotal(100, 25, false)).toBe(25);
  expect(pageTotal(undefined, 0, false)).toBe(0);
  expect(pageTotal(100, 25, undefined)).toBe(100);
});
