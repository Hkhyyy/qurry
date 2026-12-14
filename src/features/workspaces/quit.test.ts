import { describe, expect, it, vi } from "vitest";
import type { Tab } from "../tabs/types";

vi.mock("../../lib/monaco", () => ({ forgetConsoleModel: () => {} }));
const { runningStatements, runningText } = await import("./quit");

const tab = (p: Partial<Tab>): Tab => ({ id: "t", kind: "console", running: false, loadingMore: false, results: [], result: null, ...p }) as Tab;

describe("what still runs when quitting (#262)", () => {
  it("counts runs, loads, load-mores and counts; a run with a change is a write", () => {
    const tabs = [
      tab({ running: true }),
      tab({ running: true, runWrites: true }),
      // Its last run changed data, but nothing runs now
      tab({ runWrites: true }),
      tab({ kind: "table", running: true }),
      tab({ kind: "table", loadingMore: true }),
      tab({ kind: "table", result: { count: { since: 1 } } as unknown as Tab["result"] }),
      tab({ kind: "redis", running: true }),
    ];
    expect(runningStatements(tabs)).toEqual({ n: 5, writes: 1 });
    expect(runningStatements([tab({})])).toEqual({ n: 0, writes: 0 });
  });

  it("says it in one line, and what stopping a change does (the TUI's words)", () => {
    expect(runningText({ n: 0, writes: 0 })).toBe("");
    expect(runningText({ n: 1, writes: 0 })).toBe("1 statement is still running: quitting stops it.");
    expect(runningText({ n: 3, writes: 0 })).toBe("3 statements are still running: quitting stops them.");
    expect(runningText({ n: 1, writes: 1 })).toBe("1 statement is still running: quitting stops it. It may change data: what it has done so far is rolled back.");
    expect(runningText({ n: 2, writes: 1 })).toBe("2 statements are still running: quitting stops them. 1 of them may change data: what a stopped one has done so far is rolled back.");
    expect(runningText({ n: 3, writes: 2 })).toBe("3 statements are still running: quitting stops them. 2 of them may change data: what a stopped one has done so far is rolled back.");
  });
});
