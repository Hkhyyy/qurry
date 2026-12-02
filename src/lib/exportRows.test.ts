import { describe, expect, it } from "vitest";
import { dirOf, scopedRows, withExt, type GridRows } from "./exportRows";

const g: GridRows = {
  columns: ["id", "phone", "zip"].map((name) => ({ name, typeName: "TEXT" })),
  rows: [
    [1, "01012341234", "01234"],
    [2, "01098765432", "06236"],
    [3, "0212345678", "13529"],
  ],
  pick: { rows: [2, 0, 7], cols: [2, 1] },
};

describe("scopedRows", () => {
  it("all runs the query again", () => expect(scopedRows(g, "all")).toBeNull());
  it("loaded is every held row", () => expect(scopedRows(g, "loaded")).toEqual({ columns: g.columns, rows: g.rows }));
  it("a selection is its rows × columns in the grid's order, rows the result doesn't hold left out", () =>
    expect(scopedRows(g, "selection")).toEqual({
      columns: [g.columns[2], g.columns[1]],
      rows: [
        ["13529", "0212345678"],
        ["01234", "01012341234"],
      ],
    }));
  it("no grid: the query", () => expect(scopedRows(null, "loaded")).toBeNull());
});

describe("paths", () => {
  it("swaps the extension", () => {
    expect(withExt("~/Downloads/customer.csv", "xlsx")).toBe("~/Downloads/customer.xlsx");
    expect(withExt("~/Downloads/customer", "md")).toBe("~/Downloads/customer.md");
    expect(withExt("~/a.b/customer", "sql")).toBe("~/a.b/customer.sql");
  });
  it("keeps the folder", () => expect(dirOf("~/Documents/x.csv")).toBe("~/Documents"));
  it("names no folder for a bare file name (the last one stays)", () => {
    expect(dirOf("report.csv")).toBeNull();
    expect(dirOf("/x.csv")).toBe("/");
  });
});
