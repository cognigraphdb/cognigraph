import { describe, expect, test } from "bun:test";
import { pageAfterRead, readCollectionPage } from "./collection-paging.ts";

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
      return page === 1 ? ["last"] : [];
    },
    () => true,
  );
  expect(result).toEqual({ page: 1, rows: ["last"] });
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
      return [];
    },
    () => active,
  );
  expect(result).toBeUndefined();
  expect(reads).toEqual([2]);
});
