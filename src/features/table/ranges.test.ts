import { describe, expect, it } from "vitest";

import { cellsOf, copyBlock, rowsOf } from "./ranges";

const r = (top: number, bottom: number, left: number, right: number) => ({ top, bottom, left, right });

describe("several ranges", () => {
  it("copies one range as it is", () => {
    expect(copyBlock([r(1, 2, 3, 4)])).toEqual({ rows: [1, 2], columns: [3, 4] });
    expect(copyBlock([])).toBeNull();
  });

  it("copies ranges over the same columns one under the other, top to bottom", () => {
    expect(copyBlock([r(4, 4, 1, 1), r(0, 0, 1, 1), r(2, 3, 1, 1)])).toEqual({ rows: [0, 2, 3, 4], columns: [1] });
  });

  it("copies ranges over the same rows side by side, left to right", () => {
    expect(copyBlock([r(0, 1, 5, 5), r(0, 1, 1, 2)])).toEqual({ rows: [0, 1], columns: [1, 2, 5] });
  });

  it("refuses ranges that overlap or line up neither way", () => {
    expect(copyBlock([r(0, 2, 1, 1), r(2, 3, 1, 1)])).toBeNull();
    expect(copyBlock([r(0, 0, 1, 2), r(0, 0, 2, 3)])).toBeNull();
    expect(copyBlock([r(0, 0, 1, 1), r(2, 2, 3, 3)])).toBeNull();
    expect(copyBlock([r(0, 0, 1, 1), r(2, 2, 1, 2)])).toBeNull();
  });

  it("lists every cell once and the rows covered once", () => {
    expect(cellsOf([r(0, 1, 0, 0), r(1, 1, 0, 1)])).toEqual([
      [0, 0],
      [1, 0],
      [1, 1],
    ]);
    expect(rowsOf([r(3, 4, 0, 0), r(0, 0, 2, 2), r(4, 5, 1, 1)])).toEqual([0, 3, 4, 5]);
  });
});
