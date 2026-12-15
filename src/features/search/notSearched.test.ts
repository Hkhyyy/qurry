import { describe, expect, it } from "vitest";
import { notSearchedLine } from "./notSearched";

describe("notSearchedLine", () => {
  it("none left out: no line", () => {
    expect(notSearchedLine(0, 0)).toBeNull();
  });
  it("counts each reason, and only the reasons there are", () => {
    expect(notSearchedLine(1, 1)).toBe("2 tables not searched: 1 timed out, 1 failed");
    expect(notSearchedLine(3, 0)).toBe("3 tables not searched: 3 timed out");
    expect(notSearchedLine(0, 1)).toBe("1 table not searched: 1 failed");
  });
});
