import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ConnectionView, QueryResult } from "../../lib/api";
import { buildTab } from "../tabs/ops";
import { setTabs, useTabsStore } from "../tabs/store";
import { ofRun } from "./shared";

let answer: { resolve: (n: number) => void; reject: (e: unknown) => void };
const asked: unknown[][] = [];
vi.mock("../../lib/monaco", () => ({ forgetConsoleModel: () => {} }));
vi.mock("../../lib/api", async (orig) => ({
  ...(await orig<typeof import("../../lib/api")>()),
  api: {
    countRows: (...a: unknown[]) => (asked.push(a), new Promise<number>((resolve, reject) => (answer = { resolve, reject }))),
    cancelCount: async () => true,
  },
}));
const { countable, countRows, counting, countsRows } = await import("./rowCount");

const conn = { id: "dev", name: "[DEV] shop_app", kind: "postgres", database: "shop_app" } as ConnectionView;
const page = (truncated: boolean): QueryResult => ({ columns: [{ name: "id", typeName: "INT8" }], rows: [[1], [2]], rowsAffected: 0, truncated, elapsedMs: 1, hasResultSet: true });
const tabNow = (id: string) => useTabsStore.getState().tabs.find((t) => t.id === id)!;

beforeEach(() => (setTabs([]), (asked.length = 0)));

describe("counting all rows (#233)", () => {
  it("a table tab: its table and filter; counting while it runs, the total after, a status line each", async () => {
    const tab = { ...buildTab(conn, "table", { edit: { schema: "public", table: "users", pk: ["id"] } }, 0, "users"), result: page(true), where: "name = 'O''Brien'", orderBy: "id desc" };
    setTabs([tab]);
    const status: string[] = [];
    const done = countRows(tab, (s) => status.push(s));
    expect(asked).toEqual([[tab.id, { schema: "public", table: "users", filter: "name = 'O''Brien'" }, undefined]]);
    expect(counting(tabNow(tab.id))).toBe(true);
    // Asked again while it counts: nothing more
    void countRows(tabNow(tab.id), () => {});
    expect(asked).toHaveLength(1);
    answer.resolve(1234567);
    await done;
    expect(tabNow(tab.id).result?.count).toEqual({ total: 1234567 });
    expect(counting(tabNow(tab.id))).toBe(false);
    expect(status).toEqual(["1,234,567 rows counted"]);
  });

  it("a console's shown result: its statement by its id (no table); a failure says why and clears the count", async () => {
    const r = { ...page(true), resultId: 7 };
    const tab = { ...buildTab(conn, "console", {}, 0, "console"), results: [{ id: "e1", kind: "result" as const, sql: "select * from users", result: r }], activeResult: "e1" };
    setTabs([tab as never]);
    const status: string[] = [];
    const done = countRows(tabNow(tab.id), (s) => status.push(s));
    expect(asked).toEqual([[tab.id, undefined, 7]]);
    answer.reject("Couldn't count the rows: counting runs it again, and it isn't a plain read");
    await done;
    expect(tabNow(tab.id).results[0].result?.count).toBeUndefined();
    expect(status).toEqual(["Couldn't count the rows: counting runs it again, and it isn't a plain read"]);
  });

  it("an answer for a result the tab ran again since is dropped; a load-more of the same run keeps it", async () => {
    const tab = { ...buildTab(conn, "table", { edit: { schema: "public", table: "users", pk: ["id"] } }, 0, "users"), result: page(true) };
    setTabs([tab]);
    const status: string[] = [];
    let done = countRows(tab, (s) => status.push(s));
    // A load-more: a new object of the same run
    const more = ofRun({ ...tabNow(tab.id).result!, rows: [[1], [2], [3]] }, tabNow(tab.id).result!);
    setTabs([{ ...tabNow(tab.id), result: more }]);
    answer.resolve(9);
    await done;
    expect(tabNow(tab.id).result?.count).toEqual({ total: 9 });
    // Ran again: a new run, no count; the old answer doesn't land on it
    setTabs([{ ...tabNow(tab.id), result: page(true) }]);
    done = countRows(tabNow(tab.id), (s) => status.push(s));
    setTabs([{ ...tabNow(tab.id), result: page(true) }]);
    answer.reject("Count cancelled");
    await done;
    expect(tabNow(tab.id).result?.count).toBeUndefined();
    expect(status).toEqual(["9 rows counted"]);
  });

  it("only PostgreSQL and MySQL count, and only a result with more to load", async () => {
    expect([countsRows("postgres"), countsRows("mysql"), countsRows("sqlite"), countsRows("redis")]).toEqual([true, true, false, false]);
    const tab = { ...buildTab(conn, "table", { edit: { schema: "public", table: "users", pk: ["id"] } }, 0, "users"), result: page(false) };
    setTabs([tab]);
    await countRows(tab, () => {});
    expect(asked).toEqual([]);
    const more = { ...tab, result: page(true) };
    expect([countable(more, "postgres"), countable(more, "sqlite"), countable(tab, "postgres"), countable({ ...more, result: { ...page(true), count: { total: 3 } } }, "mysql")]).toEqual([true, false, false, false]);
  });

  it("a console result the core keeps, any of its result tabs; not one that says why it can't load more (#239)", () => {
    const entry = (id: string, result: QueryResult) => ({ id, kind: "result" as const, sql: "select * from users", result });
    const kept = { ...page(true), resultId: 1 };
    const tab = { ...buildTab(conn, "console", {}, 0, "console"), results: [entry("a", kept), entry("b", { ...kept, resultId: 2 }), entry("c", page(true)), entry("d", { ...kept, moreError: "Couldn't load more rows: Its cursor ended …" })] };
    const on = (activeResult: string) => countable({ ...tab, activeResult } as never, "postgres");
    expect(["a", "b", "c", "d", "output"].map(on)).toEqual([true, true, false, false, false]);
    // Counting one of them counts as the tab counting (⌘F2 stops it), whichever tab is shown
    const busy = { ...tab, activeResult: "b", results: [entry("a", { ...kept, count: { since: 1 } }), ...tab.results.slice(1)] };
    expect(counting(busy as never)).toBe(true);
    expect(counting(tab as never)).toBe(false);
  });
});
