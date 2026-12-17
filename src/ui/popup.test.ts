import { describe, expect, it } from "vitest";
import { clampDrag, listKey as listKeyOf, matchOptions, menuKey, modArrow, placePopup, topOf } from "./popup";

const ev = (key: string, mods: { ctrlKey?: boolean; metaKey?: boolean; altKey?: boolean; shiftKey?: boolean } = {}) => ({ key, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, ...mods });
const listKey = (key: string, active: number, count: number) => listKeyOf(ev(key), active, count);

const TYPES = ["integer", "bigint", "smallint", "numeric(10,2)", "text", "timestamp", "timestamptz", "time", "interval", "text[]"];

describe("matchOptions: free-text suggestions for a combo box", () => {
  it("lists everything for an empty query, in the given order", () => expect(matchOptions(TYPES, "  ")).toEqual(TYPES));
  it("prefix matches before the ones that only contain it, each in the given order", () => expect(matchOptions(TYPES, "int")).toEqual(["integer", "interval", "bigint", "smallint"]));
  it("ignores case", () => expect(matchOptions(TYPES, "BIG")).toEqual(["bigint"]));
  it("an exact match comes first, so ↩ keeps what was typed", () => expect(matchOptions(TYPES, "time")).toEqual(["time", "timestamp", "timestamptz"]));
  it("nothing matches: no rows (no popup)", () => expect(matchOptions(TYPES, "varchar(100)")).toEqual([]));
  it("punctuation is literal", () => expect(matchOptions(TYPES, "(10")).toEqual(["numeric(10,2)"]));
});

describe("listKey: the keyboard of a list popup", () => {
  it.each([
    ["ArrowDown", 3, 4],
    ["ArrowUp", 3, 2],
    ["PageDown", 3, 13],
    ["PageUp", 15, 5],
  ])("%s from %i → %i", (key, from, to) => expect(listKey(key, from, 50)).toBe(to));
  it("stays inside the list", () => {
    expect(listKey("ArrowUp", 0, 5)).toBe(0);
    expect(listKey("ArrowDown", 4, 5)).toBe(4);
    expect(listKey("PageUp", 3, 5)).toBe(0);
    expect(listKey("PageDown", 3, 5)).toBe(4);
  });
  it("↩ picks the highlighted row, ⎋ closes", () => {
    expect(listKey("Enter", 2, 5)).toBe("pick");
    expect(listKey("Escape", 2, 5)).toBe("close");
  });
  it("↩ in an empty list isn't handled (falls through to the field)", () => expect(listKey("Enter", 0, 0)).toBeNull());
  it("other keys aren't handled", () => {
    expect(listKey("a", 0, 5)).toBeNull();
    expect(listKey("Tab", 0, 5)).toBeNull();
  });
  it("an arrow with ⌃ ⌘ ⌥ isn't the list's: it stays for the system (⌃← ⌃→ switch the macOS Space); ⇧ still moves", () => {
    for (const m of ["ctrlKey", "metaKey", "altKey"]) for (const k of ["ArrowDown", "ArrowUp"]) expect(listKeyOf(ev(k, { [m]: true }), 2, 5)).toBeNull();
    expect(listKeyOf(ev("ArrowDown", { shiftKey: true }), 2, 5)).toBe(3);
    expect(listKeyOf(ev("Enter", { metaKey: true }), 2, 5)).toBe("pick");
  });
});

describe("modArrow: an arrow with ⌃ ⌘ ⌥", () => {
  it("is one with any of them, on any arrow", () => {
    for (const k of ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"]) for (const m of ["ctrlKey", "metaKey", "altKey"]) expect(modArrow(ev(k, { [m]: true }))).toBe(true);
  });
  it("isn't a plain or ⇧ arrow, or another key with a modifier", () => {
    expect(modArrow(ev("ArrowRight"))).toBe(false);
    expect(modArrow(ev("ArrowRight", { shiftKey: true }))).toBe(false);
    expect(modArrow(ev("Tab", { ctrlKey: true }))).toBe(false);
    expect(modArrow(ev("a", { metaKey: true }))).toBe(false);
  });
});

describe("placePopup: under the field, above it when there's no room, inside the window", () => {
  const view = { width: 1000, height: 800 };
  const field = { left: 300, top: 100, bottom: 126, width: 120 };
  it("right under the field, left-aligned to it", () => expect(placePopup(field, { width: 160, height: 200 }, view)).toEqual({ left: 300, top: 128 }));
  it("flips above when it doesn't fit below", () => expect(placePopup({ ...field, top: 700, bottom: 726 }, { width: 160, height: 200 }, view)).toEqual({ left: 300, top: 498 }));
  it("stays below when there's even less room above", () => expect(placePopup({ ...field, top: 150, bottom: 176 }, { width: 160, height: 700 }, view).top).toBe(178));
  it("never leaves the window on the right or the top", () => {
    expect(placePopup({ ...field, left: 900 }, { width: 160, height: 200 }, view).left).toBe(832);
    expect(placePopup({ ...field, top: 500, bottom: 526 }, { width: 160, height: 600 }, view).top).toBe(8);
  });
});

describe("clampDrag: a dialog moved by its title bar stays inside the window", () => {
  const view = { width: 1000, height: 800 };
  const base = { left: 250, top: 64, width: 500, height: 400 };
  it("moves freely inside", () => expect(clampDrag({ x: -100, y: 200 }, base, view)).toEqual({ x: -100, y: 200 }));
  it("stops at each edge", () => {
    expect(clampDrag({ x: -900, y: -900 }, base, view)).toEqual({ x: -250, y: -64 });
    expect(clampDrag({ x: 900, y: 900 }, base, view)).toEqual({ x: 250, y: 336 });
  });
  it("a narrower window pulls a moved dialog back in", () => expect(clampDrag({ x: 250, y: 0 }, base, { width: 800, height: 800 })).toEqual({ x: 50, y: 0 }));
  it("one larger than the window keeps its top left corner in", () => expect(clampDrag({ x: 30, y: 30 }, { left: 0, top: 0, width: 1200, height: 900 }, view)).toEqual({ x: 0, y: 0 }));
});

describe("topOf: the window Esc closes", () => {
  it("the highest layer wins over DOM order: a confirm (400) opened before a dialog (100) that came later", () =>
    expect(topOf([{ id: "confirm", z: 400 }, { id: "update", z: 100 }], (w) => w.z)?.id).toBe("confirm"));
  it("among equals, the last opened", () => expect(topOf([{ id: "a", z: 100 }, { id: "b", z: 100 }], (w) => w.z)?.id).toBe("b"));
  it("none open: none", () => expect(topOf([], () => 0)).toBeUndefined());
});

describe("menuKey: the keyboard of a menu (#215)", () => {
  // The color swatch row is a stop without a name
  const STOPS = ["New Query Console", "Refresh", "　Show System Schemas", "✓ Read-only", "Rename…", null];
  it("↓ and ↑ go round", () => {
    expect(menuKey("ArrowDown", 0, STOPS)).toBe(1);
    expect(menuKey("ArrowDown", 5, STOPS)).toBe(0);
    expect(menuKey("ArrowUp", 0, STOPS)).toBe(5);
  });
  it("opened by the pointer (nothing focused): ↓ the first, ↑ the last", () => {
    expect(menuKey("ArrowDown", -1, STOPS)).toBe(0);
    expect(menuKey("ArrowUp", -1, STOPS)).toBe(5);
  });
  it("Home and End", () => {
    expect(menuKey("Home", 3, STOPS)).toBe(0);
    expect(menuKey("End", 1, STOPS)).toBe(5);
  });
  it("a letter jumps to the next item starting with it, round, ignoring case", () => {
    expect(menuKey("r", 0, STOPS)).toBe(1);
    expect(menuKey("R", 1, STOPS)).toBe(3);
    expect(menuKey("r", 4, STOPS)).toBe(1);
    expect(menuKey("n", -1, STOPS)).toBe(0);
  });
  it("a ✓ or blank before the name doesn't count", () => expect(menuKey("s", 0, STOPS)).toBe(2));
  it("no match, other keys, no stops: no move", () => {
    expect(menuKey("z", 0, STOPS)).toBeNull();
    expect(menuKey(" ", 0, STOPS)).toBeNull();
    expect(menuKey("Enter", 0, STOPS)).toBeNull();
    expect(menuKey("ArrowRight", 0, STOPS)).toBeNull();
    expect(menuKey("ArrowDown", -1, [])).toBeNull();
  });
});
