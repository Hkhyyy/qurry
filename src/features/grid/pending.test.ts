import { beforeEach, describe, expect, it, vi } from "vitest";
import type { QueryResult } from "../../lib/api";
import type { Tab } from "../tabs/types";
import { forgetEdits, keep, keptOf, onForget, pendingCount, pendingStatements } from "./pending";

const answers = vi.hoisted(() => ({ choose: [] as ("ok" | "alt" | null)[], ask: [] as boolean[], asked: [] as unknown[], notices: [] as string[] }));
vi.mock("../../ui", () => ({ choose: async (o: unknown) => (answers.asked.push(o), answers.choose.shift() ?? null) }));
vi.mock("../../lib/dialogs", () => ({
  ask: async (message: string, o: object) => (answers.asked.push({ message, ...o }), answers.ask.shift() ?? false),
  notice: async (message: string) => void answers.notices.push(message),
}));
const { pendingItems, pendingText, registerPendingDeps, settlePending } = await import("./askPending");

const result = (): QueryResult =>
  ({
    columns: [{ name: "id", typeName: "INT4" }, { name: "user_name", typeName: "VARCHAR" }, { name: "data", typeName: "JSONB" }],
    rows: [[1, "a", "{}"], [2, "b", "{}"]],
    rowsAffected: 0,
    truncated: false,
    elapsedMs: 1,
    hasResultSet: true,
  }) as QueryResult;
const edits = (r: QueryResult, changes: Record<number, Record<number, string>>, draft: { r: number; c: number; text: string } | null = null) =>
  keep(r, { sel: null, changes, deleted: new Set(), added: [], draft: draft && { ...draft, base: String(r.rows[draft.r][draft.c]), editable: true } });
const users = { schema: "public", table: "users", pk: ["id"] };
const tableTab = (r: QueryResult, title = "users", extra: Partial<Tab> = {}) =>
  ({ id: title, kind: "table", title, result: r, edit: users, lastSql: "q", tableSql: "q", connId: "dev", results: [], ...extra }) as unknown as Tab;

describe("pending edits kept by result", () => {
  it("count changed rows, deleted and added rows, and a Value Editor text in a row not counted yet", () => {
    const r = result();
    expect(pendingCount(r)).toBe(0);
    edits(r, { 0: { 1: "x" } }, { r: 1, c: 1, text: "y" });
    expect(pendingCount(r)).toBe(2);
    // The draft is in a changed row: still one row
    edits(r, { 1: { 1: "x" } }, { r: 1, c: 2, text: '{"a":1}' });
    expect(pendingCount(r)).toBe(1);
  });

  it("forgetting the edits keeps the cell, and tells a grid showing that result", () => {
    const r = result();
    const sel = { ranges: [], anchor: { r: 1, c: 1 }, cur: { r: 1, c: 1 } };
    keep(r, { sel, changes: { 0: { 1: "x" } }, deleted: new Set([1]), added: [], draft: null });
    const told: QueryResult[] = [];
    const off = onForget((x) => told.push(x));
    forgetEdits(r);
    off();
    expect(told).toEqual([r]);
    expect(pendingCount(r)).toBe(0);
    expect(keptOf(r).sel).toBe(sel);
  });

  it("Submit's statements apply the Value Editor's text first; a json column refuses text that isn't JSON", () => {
    const r = result();
    edits(r, { 0: { 1: "x" } }, { r: 1, c: 1, text: "y" });
    expect(pendingStatements(r, { edit: users, quoting: "postgres" })).toEqual([
      "UPDATE public.users SET user_name = 'x' WHERE id = '1';",
      "UPDATE public.users SET user_name = 'y' WHERE id = '2';",
    ]);
    edits(r, {}, { r: 0, c: 2, text: "not json" });
    expect(() => pendingStatements(r, { edit: users, quoting: "postgres" })).toThrow(/^data not changed: /);
  });
});

describe("the question before closing, reloading, running or quitting", () => {
  const submitted: string[][] = [];
  const reloaded: string[] = [];
  beforeEach(() => {
    Object.assign(answers, { choose: [], ask: [], asked: [], notices: [] });
    submitted.length = 0;
    reloaded.length = 0;
    registerPendingDeps({
      submit: async (tab, sql) => {
        if (tab.title === "broken") throw "duplicate key";
        submitted.push(sql);
        return true;
      },
      reload: (tab) => void reloaded.push(tab.title),
      quoting: () => "postgres",
    });
  });

  it("says how many, and that closing rolls back open transactions", () => {
    const r = result();
    edits(r, { 0: { 1: "x" } });
    const items = pendingItems([tableTab(r), tableTab(result(), "clean")]);
    expect(items.map((x) => [x.tab.title, x.n])).toEqual([["users", 1]]);
    expect(pendingText(items, "quitting", true, 0)).toBe("1 pending change is not saved to the database. Submit or discard it before quitting?");
    expect(pendingText([...items, { ...items[0], n: 2 }], "closing", false, 2)).toBe(
      "3 pending changes are not saved to the database. Discard them before closing?\n\n2 consoles have uncommitted changes: closing rolls them back.",
    );
  });

  it("nothing pending: nothing asked", async () => {
    expect(await settlePending([], "quitting")).toBe("none");
    expect(answers.asked).toEqual([]);
  });

  it("Cancel keeps the edits; Discard drops them; Submit saves each one", async () => {
    const [a, b] = [result(), result()];
    edits(a, { 0: { 1: "x" } });
    edits(b, { 1: { 1: "y" } });
    const items = () => pendingItems([tableTab(a), tableTab(b, "contracts", { edit: { ...users, table: "contracts" } })]);
    answers.choose = [null];
    expect(await settlePending(items(), "quitting")).toBe("stop");
    expect(pendingCount(a) + pendingCount(b)).toBe(2);
    answers.choose = ["ok"];
    expect(await settlePending(items(), "quitting")).toBe("go");
    expect(submitted).toEqual([["UPDATE public.users SET user_name = 'x' WHERE id = '1';"], ["UPDATE public.contracts SET user_name = 'y' WHERE id = '2';"]]);
    expect(pendingCount(a) + pendingCount(b)).toBe(0);
    edits(a, { 0: { 1: "z" } });
    answers.choose = ["alt"];
    expect(await settlePending(items(), "quitting")).toBe("go");
    expect(pendingCount(a)).toBe(0);
    expect(submitted).toHaveLength(2);
  });

  it("a Submit that fails stops there, says why, and shows the rows of the ones saved before it again", async () => {
    const [a, b] = [result(), result()];
    edits(a, { 0: { 1: "x" } });
    edits(b, { 0: { 1: "y" } });
    answers.choose = ["ok"];
    expect(await settlePending(pendingItems([tableTab(a), tableTab(b, "broken")]), "quitting")).toBe("stop");
    expect(reloaded).toEqual(["users"]);
    expect(answers.notices).toEqual(["broken: duplicate key"]);
    expect(pendingCount(b)).toBe(1);
  });

  it("quitting with a console in a transaction: one question, Discard only (a Submit would roll back with it)", async () => {
    const r = result();
    edits(r, { 0: { 1: "x" } });
    const console_ = { id: "c", kind: "console", title: "console", inTx: true, txManual: true, connId: "dev", results: [{ id: "e1", result: { ...r, edit: users } }] } as unknown as Tab;
    keep(console_.results[0].result!, keptOf(r));
    answers.ask = [true];
    expect(await settlePending(pendingItems([console_]), "quitting", { rollback: [console_] })).toBe("go");
    expect(answers.asked).toEqual([
      expect.objectContaining({ message: "1 pending change is not saved to the database. Discard it before quitting?\n\nA console has uncommitted changes: quitting rolls them back.", okLabel: "Discard" }),
    ]);
    expect(submitted).toEqual([]);
  });
});
