import { describe, expect, it } from "vitest";

import {
  defaultLayout,
  hideColumn,
  isDefaultLayout,
  layoutFor,
  nearestShown,
  placeColumn,
  positions,
  showAll,
  showColumn,
  shownColumns,
  stepColumn,
  stepShown,
} from "./columns";

const columns = ["id", "name", "qty", "note", "price"].map((name) => ({ name }));
const base = defaultLayout(columns);

describe("column layout", () => {
  it("shows every column in the page's order until changed", () => {
    expect(shownColumns(base)).toEqual([0, 1, 2, 3, 4]);
    expect(positions(base)).toEqual([0, 1, 2, 3, 4]);
    expect(isDefaultLayout(base)).toBe(true);
  });

  it("hides and shows columns, never the last one shown", () => {
    const l = hideColumn(hideColumn(base, 2), 0);
    expect(shownColumns(l)).toEqual([1, 3, 4]);
    expect(positions(l)).toEqual([-1, 0, -1, 1, 2]);
    expect(shownColumns(showColumn(l, 2))).toEqual([1, 2, 3, 4]);
    expect(showAll(l).hidden).toEqual([]);

    let one = base;
    for (const c of [0, 1, 2, 3, 4]) one = hideColumn(one, c);
    expect(shownColumns(one)).toEqual([4]);
  });

  it("moves a column before or after another, hidden ones keeping their place", () => {
    expect(placeColumn(base, 4, 1).order).toEqual([0, 4, 1, 2, 3]);
    expect(placeColumn(base, 0, 3, true).order).toEqual([1, 2, 3, 0, 4]);
    expect(placeColumn(base, 2, 2)).toBe(base);
    expect(placeColumn(base, 1, 2)).toBe(base); // already just before it

    // The chooser steps through every column; the header's menu past the next shown one.
    expect(stepColumn(base, 0, -1)).toBe(base);
    expect(stepColumn(base, 1, 1).order).toEqual([0, 2, 1, 3, 4]);
    const hidden = hideColumn(base, 2);
    expect(stepShown(hidden, 1, 1).order).toEqual([0, 2, 3, 1, 4]);
    expect(stepShown(hidden, 3, -1).order).toEqual([0, 3, 1, 2, 4]);
    expect(shownColumns(stepShown(hidden, 3, -1))).toEqual([0, 3, 1, 4]);
    expect(stepShown(hidden, 4, 1)).toBe(hidden);
  });

  it("finds where a selection goes when its column is hidden", () => {
    const l = hideColumn(hideColumn(base, 2), 3);
    expect(nearestShown(l, 1)).toBe(1);
    expect(nearestShown(l, 2)).toBe(4);
    expect(nearestShown(hideColumn(l, 4), 3)).toBe(1);
  });

  it("applies a layout only to the columns it was made for", () => {
    const l = hideColumn(placeColumn(base, 4, 0), 1);
    expect(layoutFor(l, columns)).toBe(l);
    expect(layoutFor(l, [...columns, { name: "added" }])).toEqual(defaultLayout([...columns, { name: "added" }]));
    expect(layoutFor(l, columns.map((c) => (c.name === "qty" ? { name: "quantity" } : c)))).toEqual(
      defaultLayout(columns.map((c) => (c.name === "qty" ? { name: "quantity" } : c))),
    );
    expect(layoutFor(null, columns)).toEqual(base);
    expect(isDefaultLayout(l)).toBe(false);
  });
});
