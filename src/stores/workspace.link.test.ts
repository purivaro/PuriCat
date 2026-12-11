import { beforeEach, describe, expect, it, vi } from "vitest";

import type { LinkShowRequest, RunOutcome } from "../lib/types";

const setSetting = vi.fn(() => Promise.resolve());
const closeConsole = vi.fn(() => Promise.resolve());
vi.mock("../lib/ipc", () => ({ ipc: { setSetting, closeConsole } }));

const { MAX_LINK_TABS, linkNote, shownOutcome, sqlSeed, tableTabId, useWorkspace } = await import("./workspace");

const outcome: RunOutcome = {
  statements: [
    {
      sql: "SELECT 1",
      kind: "read",
      status: "ok",
      results: [{ id: 0, columns: [], rows: [], truncated: [], capped: false }],
      rowsAffected: null,
      message: null,
      notices: [],
      elapsedMs: 3,
    },
  ],
  skipped: 0,
  resume: null,
  inTransaction: false,
  connectionLost: false,
  elapsedMs: 3,
};

let next = 0;
const query = (sql: string, ran: RunOutcome | null = null): LinkShowRequest => ({
  id: next++,
  kind: "query",
  connectionId: "c1",
  client: "claude-code 2.1.332",
  folder: "/Users/someone/site",
  table: null,
  objectKind: null,
  tabId: `sql:link-${next}`,
  database: "shop",
  sql,
  outcome: ran,
});
const table = (name: string): LinkShowRequest => ({
  ...query(""),
  kind: "table",
  table: { database: "shop", schema: null, name },
  objectKind: "table",
  tabId: null,
  sql: null,
});

describe("showFromLink", () => {
  beforeEach(() => useWorkspace.getState().closeAll());

  it("opens a query tab in front with the text, the run and who asked", () => {
    const request = query("SELECT 1", outcome);
    const title = useWorkspace.getState().showFromLink(request);
    const { tabs, activeId } = useWorkspace.getState();
    expect(title).toBe("Query 1");
    expect(activeId).toBe(request.tabId);
    expect(tabs).toContainEqual({ id: request.tabId, kind: "sql", connectionId: "c1", database: "shop", title: "Query 1" });
    expect(sqlSeed(request.tabId!)).toBe("SELECT 1");
    expect(shownOutcome(request.tabId!)).toBe(outcome);
    expect(linkNote(request.tabId!)).toEqual({ client: "claude-code 2.1.332", folder: "/Users/someone/site", ran: true });
  });

  it("says when the query was not run, and forgets it all when the tab closes", () => {
    const request = query("SELECT 2");
    useWorkspace.getState().showFromLink(request);
    expect(linkNote(request.tabId!)?.ran).toBe(false);
    expect(shownOutcome(request.tabId!)).toBeUndefined();
    useWorkspace.getState().close(request.tabId!);
    expect(linkNote(request.tabId!)).toBeUndefined();
    expect(closeConsole).toHaveBeenCalledWith(request.tabId);
  });

  it("opens a table once, and brings it forward again without counting it twice", () => {
    useWorkspace.getState().showFromLink(table("orders"));
    useWorkspace.getState().showFromLink(table("orders"));
    const id = tableTabId("c1", { database: "shop", schema: null, name: "orders" });
    expect(useWorkspace.getState().tabs.filter((t) => t.id === id)).toHaveLength(1);
    expect(useWorkspace.getState().activeId).toBe(id);
  });

  it(`refuses more than ${MAX_LINK_TABS} tabs of its own, until one closes`, () => {
    const opened = Array.from({ length: MAX_LINK_TABS }, (_, i) => query(`SELECT ${i}`));
    for (const request of opened) useWorkspace.getState().showFromLink(request);
    expect(() => useWorkspace.getState().showFromLink(query("SELECT 99"))).toThrow(/Ask the person to close some/);
    expect(() => useWorkspace.getState().showFromLink(table("orders"))).toThrow(/Ask the person to close some/);
    // A tab the person opened does not count.
    useWorkspace.getState().openSql("c1", "shop", "SELECT 'mine'");
    useWorkspace.getState().close(opened[0]!.tabId!);
    expect(useWorkspace.getState().showFromLink(query("SELECT 100"))).toMatch(/^Query \d+$/);
  });
});
