import { describe, expect, it } from "vitest";

import { arrange, cleanGroup, CONNECTION_COLORS, COLOR_ORDER, groupNames } from "./connectionGroups";

const c = (name: string, group: string | null = null, favorite = false) => ({ connection: { name, group, favorite } });

describe("connection groups", () => {
  it("tidies a group's name as the backend does", () => {
    expect(cleanGroup("  Web \t  sites ")).toBe("Web sites");
    expect(cleanGroup("   ")).toBeNull();
    expect(cleanGroup("ลูกค้า")).toBe("ลูกค้า");
  });

  it("lists each group once, in name order, numbers as numbers", () => {
    expect(groupNames([{ group: "web" }, { group: null }, { group: "Archive" }, { group: "web" }, { group: "Site 10" }, { group: "Site 9" }])).toEqual([
      "Archive",
      "Site 9",
      "Site 10",
      "web",
    ]);
  });

  it("puts favourites first, then groups, then the rest, each in the order given", () => {
    const items = [c("a"), c("b", "Web"), c("c", "Archive"), c("d", "Web", true), c("e"), c("f", "Web")];
    const laid = arrange(items);
    expect(laid.favorites.map((v) => v.connection.name)).toEqual(["d"]);
    expect(laid.groups.map((g) => [g.name, g.items.map((v) => v.connection.name)])).toEqual([
      ["Archive", ["c"]],
      ["Web", ["b", "f"]],
    ]);
    expect(laid.ungrouped.map((v) => v.connection.name)).toEqual(["a", "e"]);
    // A group whose only connections are favourites has nothing left to show.
    expect(arrange([c("x", "Solo", true)]).groups).toEqual([]);
  });

  it("has a fill for every colour the backend takes", () => {
    expect(COLOR_ORDER).toEqual(["red", "orange", "amber", "green", "teal", "blue", "violet", "pink", "gray"]);
    for (const hex of Object.values(CONNECTION_COLORS)) expect(hex).toMatch(/^#[0-9a-f]{6}$/);
  });
});
