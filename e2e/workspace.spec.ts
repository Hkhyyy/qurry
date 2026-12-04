import { readFileSync } from "node:fs";
import type { Page } from "@playwright/test";
import { asIpc, dialog, expect, menuItem, openApp, runAll, tabStrips, test } from "./app";

// Captured from the app as it saves today: two workspaces, same-name tables, a console with SQL, a right split
const fixture = readFileSync(new URL("fixtures/workspace-gui.json", import.meta.url), "utf8");

test("a saved workspace restores and saves back unchanged", async ({ page }) => {
  await page.addInitScript((ws) => {
    // The mock keeps the workspace file in localStorage; count the app's saves
    localStorage.setItem("mock-ws", ws);
    const set = Storage.prototype.setItem;
    (window as any).__wsSaves = 0;
    Storage.prototype.setItem = function (k: string, v: string) {
      if (k === "mock-ws") (window as any).__wsSaves++;
      return set.call(this, k, v);
    };
  }, fixture);
  await openApp(page);
  await expect.poll(() => tabStrips(page)).toEqual(["public.users | shop_app.billing.users | console [DEV] shop_app", "shop_app.billing.users"]);
  await expect(page.getByRole("button", { name: /Reports$/ })).toBeVisible();
  await expect.poll(() => page.evaluate(() => (window as any).__wsSaves)).toBeGreaterThan(0);
  const saved = await page.evaluate(() => localStorage.getItem("mock-ws"));
  expect(JSON.parse(saved!)).toEqual(JSON.parse(fixture));
});

test("tab labels catch up once WebAssembly loads after the tabs restored", async ({ page }) => {
  await page.addInitScript((ws) => localStorage.setItem("mock-ws", ws), fixture);
  // Hold the module fetch until the restored tabs have drawn with the fallback labels
  let release = () => {};
  const held = new Promise<void>((r) => (release = r));
  await page.route((u) => u.pathname.endsWith(".wasm") && !u.search, async (r) => {
    await held;
    await r.continue();
  });
  await openApp(page);
  await expect.poll(() => tabStrips(page)).toEqual(["users | users | console [DEV] shop_app", "users"]);
  release();
  await expect.poll(() => tabStrips(page)).toEqual(["public.users | shop_app.billing.users | console [DEV] shop_app", "shop_app.billing.users"]);
});

test("the rail's footer opens Keymap Reference and Settings; the status bar no longer has them", async ({ page }) => {
  await openApp(page);
  const foot = page.locator(".ws-bar .ws-foot");
  await foot.getByRole("button", { name: /^Keymap Reference/ }).click();
  await expect(dialog(page).locator(".ui-modal-title")).toHaveText("Keymap Reference");
  await page.keyboard.press("Escape");
  await expect(dialog(page)).toHaveCount(0);
  await foot.getByRole("button", { name: /^Settings/ }).click();
  await expect(dialog(page).locator(".ui-modal-title")).toHaveText("Settings");
  await page.keyboard.press("Escape");
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.locator(".statusbar").getByRole("button", { name: /Settings|Keymap/ })).toHaveCount(0);
  // The update badge stays in the status bar
  await expect(page.locator(".statusbar")).toContainText("available");
});

test("with many workspaces the list scrolls and the footer stays at the bottom", async ({ page }) => {
  const many = {
    version: 2,
    shared: true,
    current: "w30",
    workspaces: Array.from({ length: 30 }, (_, i) => ({ id: `w${i + 1}`, name: `Workspace ${i + 1}`, connIds: ["dev"], tabs: [], panes: { t: "leaf", g: 0 }, activeIds: [-1, -1, -1, -1], focused: 0 })),
  };
  await page.addInitScript((ws) => localStorage.setItem("mock-ws", ws), JSON.stringify(many));
  await openApp(page);
  const list = page.locator(".ws-bar .ws-list");
  const foot = page.locator(".ws-bar .ws-foot");
  await expect(list.getByRole("button", { name: /Workspace \d+$/ })).toHaveCount(30);
  expect(await list.evaluate((e) => e.scrollHeight > e.clientHeight)).toBe(true);
  // The current workspace (the last one) is scrolled into view
  await expect(list.getByRole("button", { name: /Workspace 30$/ })).toBeInViewport();
  const bottom = async () => (await foot.boundingBox())!.y + (await foot.boundingBox())!.height;
  const barBottom = (await page.locator(".ws-bar").boundingBox())!;
  expect(Math.round(await bottom())).toBe(Math.round(barBottom.y + barBottom.height));
  await list.evaluate((e) => (e.scrollTop = 0));
  await expect(list.getByRole("button", { name: /Workspace 1$/ })).toBeInViewport();
  expect(Math.round(await bottom())).toBe(Math.round(barBottom.y + barBottom.height));
  await expect(foot.getByRole("button", { name: /^Settings/ })).toBeInViewport();
  await foot.getByRole("button", { name: /^Settings/ }).click();
  await expect(dialog(page).locator(".ui-modal-title")).toHaveText("Settings");
});

// ── Each workspace keeps its own explorer, the hidden ones mounted ──
const tree = (page: Page) => page.locator(".ws-explorer.on");
const row = (page: Page, name: string) => tree(page).getByRole("treeitem", { name, exact: true });

test("the keys act on the shown workspace's selection, not a hidden one's", async ({ page }) => {
  await page.addInitScript((ws) => localStorage.setItem("mock-ws", ws), fixture);
  await openApp(page);
  // Reports: [MySQL] shop's contracts selected
  await page.getByRole("button", { name: /Reports$/ }).click();
  await row(page, "contracts").click();
  await expect(tree(page).locator(".tree-node.selected")).toHaveCount(1);
  // Default has nothing selected: ⌦ in its explorer asks nothing (not a Drop… of the hidden workspace's contracts)
  await page.getByRole("button", { name: /Default$/ }).click();
  await tree(page).locator(".tree").focus();
  await page.keyboard.press("Delete");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  // Back in Reports, its own selection is what ⌦ drops
  await page.getByRole("button", { name: /Reports$/ }).click();
  await tree(page).locator(".tree").focus();
  await page.keyboard.press("Delete");
  await expect(page.getByRole("dialog").locator(".ui-detail-text")).toHaveText(["DROP TABLE shop.contracts;"]);
});

// A user report (0.3.0): back from a workspace with a Redis source selected, ⌘⇧L opened a Redis console, and every new console after it
test("⌘⇧L opens a console for the shown workspace's selection, after visiting another workspace; nothing selected falls back to nothing", async ({ page }) => {
  const ws = (id: string, name: string, connIds: string[]) => ({ id, name, connIds, tabs: [], panes: { t: "leaf", g: 0 }, activeIds: [-1, -1, -1, -1], focused: 0 });
  const file = { version: 2, shared: true, current: "w3", workspaces: [ws("w3", "Production", ["dev"]), ws("w4", "Cache", ["rd"]), ws("w5", "Empty", ["dev", "rd"])] };
  await page.addInitScript((f) => localStorage.setItem("mock-ws", f), JSON.stringify(file));
  await openApp(page);
  const go = (name: string) => page.getByRole("button", { name: new RegExp(`${name}$`) }).click();
  const consoles = () => page.getByRole("tab", { name: /^console(_\d+)? / });
  await tree(page).getByRole("treeitem", { name: /^\[DEV\] shop_app/ }).click();
  await go("Cache");
  await tree(page).getByRole("treeitem", { name: /^\[Redis\] cache/ }).click();
  for (const n of [1, 2]) {
    await go("Production");
    await page.keyboard.press("Meta+Shift+L");
    await expect(consoles()).toHaveCount(n);
    await expect(consoles().last()).toHaveAccessibleName(/^console(_\d+)? \[DEV\] shop_app/);
    await go("Cache");
  }
  // Nothing selected and no tab: no console (not one for the Cache workspace's Redis selection)
  await go("Empty");
  await page.keyboard.press("Meta+Shift+L");
  await page.waitForTimeout(300);
  await expect(consoles()).toHaveCount(0);
});

// ── A grid's state is kept with its tab: the Value Editor panel (⇧↩) on the cell it was on (#249), pending edits (#250) ──
test.describe("grid state kept with the tab", () => {
  const tab = (title: string, group: number, extra = {}) => ({ kind: "table", title, connId: "dev", group, sql: "", where: "", orderBy: "", ...extra });
  // Main: users and contracts on the left, a console on the right; Other: empty
  const file = {
    version: 2,
    shared: true,
    current: "w1",
    workspaces: [
      {
        id: "w1",
        name: "Main",
        connIds: ["dev"],
        tabs: [tab("users", 0, { edit: { schema: "public", table: "users" } }), tab("contracts", 0, { edit: { schema: "public", table: "contracts" } }), tab("console [DEV] shop_app", 1, { kind: "console", sql: "select * from users;" })],
        panes: { t: "split", dir: "right", a: { t: "leaf", g: 0 }, b: { t: "leaf", g: 1 } },
        activeIds: [0, 2, -1, -1],
        focused: 0,
      },
      { id: "w2", name: "Other", connIds: ["dev"], tabs: [], panes: { t: "leaf", g: 0 }, activeIds: [-1, -1, -1, -1], focused: 0 },
    ],
  };
  // Set once: a reload (the relaunch) reads back what the app saved
  test.beforeEach(async ({ page }) => {
    await page.addInitScript((f) => localStorage.getItem("mock-ws") || localStorage.setItem("mock-ws", f), JSON.stringify(file));
    await openApp(page);
  });
  const users = (page: Page) => page.locator(".work-layer:visible", { has: page.getByRole("gridcell", { name: "user_1", exact: true }) });
  const panel = (page: Page) => users(page).locator(".value-panel");
  const width = async (page: Page) => Math.round((await panel(page).boundingBox())!.width);
  const go = (page: Page, name: string) => page.getByRole("button", { name: new RegExp(`${name}$`) }).click();
  /** Open the panel on users.user_name of row 3; its width */
  async function open(page: Page) {
    await users(page).getByRole("gridcell", { name: "user_3", exact: true }).click();
    await page.keyboard.press("Shift+Enter");
    await expect(panel(page).locator("textarea.ve-text")).toHaveValue("user_3");
    return width(page);
  }
  async function expectKept(page: Page, w: number) {
    await expect(panel(page).locator(".ve-title")).toHaveText("user_name : varchar");
    await expect(panel(page).locator("textarea.ve-text")).toHaveValue("user_3");
    await expect(users(page).getByRole("gridcell", { name: "user_3", exact: true })).toHaveClass(/\bactive\b/);
    expect(await width(page)).toBe(w);
  }

  test("a workspace switch and back", async ({ page }) => {
    const w = await open(page);
    await go(page, "Other");
    await expect(panel(page)).toHaveCount(0);
    await go(page, "Main");
    await expectKept(page, w);
    // The grid still has the keys: ↓ moves the cell and the panel follows
    await users(page).locator(".grid-scroll").focus();
    await page.keyboard.press("ArrowDown");
    await expect(panel(page).locator("textarea.ve-text")).toHaveValue("user_4");
  });

  test("a tab switch and back; another tab has its own", async ({ page }) => {
    const w = await open(page);
    await page.getByRole("tab", { name: /contracts/ }).click();
    await expect(page.locator(".work-layer:visible .value-panel")).toHaveCount(0);
    await page.getByRole("tab", { name: /users/ }).click();
    await expectKept(page, w);
  });

  test("a move to another pane", async ({ page }) => {
    await open(page);
    await page.getByRole("tab", { name: /users/ }).click({ button: "right" });
    await menuItem(page, "Move To Next Group").click();
    await expect.poll(() => tabStrips(page)).toEqual(["contracts", "users | console [DEV] shop_app"]);
    // The panes differ in width: the panel keeps its share of the grid, not its pixels. (contracts, on the left, has the same mock rows)
    const right = page.getByTestId("b").locator(".work-layer:visible");
    await expect(right.locator(".value-panel .ve-title")).toHaveText("user_name : varchar");
    await expect(right.locator(".value-panel textarea.ve-text")).toHaveValue("user_3");
    await expect(right.getByRole("gridcell", { name: "user_3", exact: true })).toHaveClass(/\bactive\b/);
    await expect(page.locator(".value-panel")).toHaveCount(1);
  });

  test("a console's result: a workspace switch and back", async ({ page }) => {
    const right = page.getByTestId("b").locator(".work-layer:visible");
    await right.locator(".monaco-editor").click();
    await runAll(page);
    await right.getByRole("gridcell", { name: "user_2", exact: true }).click();
    await page.keyboard.press("Shift+Enter");
    await expect(right.locator(".value-panel textarea.ve-text")).toHaveValue("user_2");
    await go(page, "Other");
    await go(page, "Main");
    await expect(right.locator(".value-panel .ve-title")).toHaveText("user_name : varchar");
    await expect(right.locator(".value-panel textarea.ve-text")).toHaveValue("user_2");
    await expect(right.getByRole("gridcell", { name: "user_2", exact: true })).toHaveClass(/\bactive\b/);
  });

  test("a relaunch: open again, closed stays closed", async ({ page }) => {
    await open(page);
    await expect.poll(() => page.evaluate(() => JSON.parse(localStorage.getItem("mock-ws")!).workspaces[0].tabs.map((t: { valuePanel?: boolean }) => !!t.valuePanel))).toEqual([true, false, false]);
    await page.reload();
    await expect(panel(page)).toBeVisible();
    await page.getByRole("tab", { name: /contracts/ }).click();
    await expect(page.locator(".work-layer:visible .value-panel")).toHaveCount(0);
    // Closed (×) is saved too
    await page.getByRole("tab", { name: /users/ }).click();
    await panel(page).getByRole("button", { name: /Close/ }).click();
    await expect.poll(() => page.evaluate(() => JSON.parse(localStorage.getItem("mock-ws")!).workspaces[0].tabs[0].valuePanel)).toBeUndefined();
  });
  // ── #250: pending edits ──
  const left = (page: Page) => page.getByTestId("a").locator(".work-layer:visible");
  const info = (page: Page) => left(page).locator(".tb-info").first();
  const submitted = (page: Page) => page.evaluate(() => ((window as any).__mockSubmitted ?? []) as string[]);
  /** users.user_name of row 2 → CHANGED_X */
  async function edit(page: Page) {
    await left(page).getByRole("gridcell", { name: "user_2", exact: true }).click();
    await page.keyboard.press("Enter");
    await page.keyboard.press("ControlOrMeta+A");
    await page.keyboard.type("CHANGED_X");
    await page.keyboard.press("Enter");
    await expect(info(page)).toHaveText("500+ rows · 1 pending");
  }

  test("an edit: a workspace switch and back keeps it, and Submit saves it", async ({ page }) => {
    await asIpc(page);
    await edit(page);
    await go(page, "Other");
    await go(page, "Main");
    await expect(info(page)).toHaveText("500+ rows · 1 pending");
    await expect(left(page).getByRole("gridcell", { name: "CHANGED_X", exact: true })).toBeVisible();
    await expect(left(page).getByRole("gridcell", { name: "user_2", exact: true })).toHaveCount(0);
    await left(page).getByRole("button", { name: /^Submit/ }).click();
    await expect.poll(() => submitted(page)).toEqual(["UPDATE public.users SET user_name = 'CHANGED_X' WHERE id = '2';"]);
    await expect(info(page)).not.toContainText("pending");
  });

  test("an added and a deleted row: a workspace switch and back keeps them", async ({ page }) => {
    const button = (name: RegExp) => left(page).getByRole("button", { name });
    await left(page).getByRole("rowheader", { name: "1", exact: true }).click();
    await button(/^Delete Row/).click();
    await button(/^Add Row/).click();
    // Showing the new row loads the next rows
    await expect(info(page)).toHaveText("620 rows · 2 pending");
    await go(page, "Other");
    await go(page, "Main");
    await expect(info(page)).toHaveText("620 rows · 2 pending");
    await expect(left(page).locator(".grid-row.deleted")).toHaveCount(1);
    await button(/^Preview Pending Changes/).click();
    await expect(dialog(page).locator(".sql-preview")).toHaveText(["DELETE FROM public.users WHERE id = '1';", "INSERT INTO public.users DEFAULT VALUES;"].join("\n"));
  });

  test("an edit: a move to another pane keeps it", async ({ page }) => {
    await edit(page);
    await page.getByRole("tab", { name: /users/ }).click({ button: "right" });
    await menuItem(page, "Move To Next Group").click();
    const right = page.getByTestId("b").locator(".work-layer:visible");
    await expect(right.locator(".tb-info").first()).toHaveText("500+ rows · 1 pending");
    await expect(right.getByRole("gridcell", { name: "CHANGED_X", exact: true })).toBeVisible();
  });

  test("a console's edit: a workspace switch and back keeps it, and a run again still asks first", async ({ page }) => {
    const right = page.getByTestId("b").locator(".work-layer:visible");
    await right.locator(".monaco-editor").click();
    await runAll(page);
    await right.getByRole("gridcell", { name: "user_2", exact: true }).click();
    await page.keyboard.press("Meta+Alt+KeyN");
    await expect(right.locator(".tb-info").first()).toContainText("1 pending");
    await go(page, "Other");
    await go(page, "Main");
    await expect(right.locator(".tb-info").first()).toContainText("1 pending");
    await right.locator(".monaco-editor").click();
    await runAll(page);
    await expect(dialog(page).locator(".ui-modal-title")).toHaveText("Pending changes");
  });

  test("Reload, after its question's Discard, drops the edits", async ({ page }) => {
    await asIpc(page);
    await edit(page);
    await left(page).getByRole("button", { name: /^Reload/ }).first().click();
    await dialog(page).getByRole("button", { name: "Discard" }).click();
    await expect(info(page)).toHaveText("500+ rows");
    await go(page, "Other");
    await go(page, "Main");
    await expect(info(page)).toHaveText("500+ rows");
    await expect(left(page).getByRole("gridcell", { name: "user_2", exact: true })).toBeVisible();
  });
});
