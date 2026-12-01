import type { Page } from "@playwright/test";
import { expect, openApp, openConsole, test, treeItem, typeSql, work } from "./app";

// Count all rows (#233): the row count's + counts a result that isn't fully loaded, as DataGrip does. The mock answers after
// __mockCountDelay ms (1,234,567, or 48,213 with a filter), fails with __mockCountError, and cancel_count stops it

const info = (page: Page) => work(page).locator(".tb-info").first();
const plus = (page: Page) => info(page).getByRole("button", { name: "Count rows" });
const stop = (page: Page) => info(page).getByRole("button", { name: "Stop Counting" });
const status = (page: Page) => page.locator(".statusbar");
const counted = (page: Page) => page.evaluate(() => (globalThis as any).__mockCounted ?? []);
const setMock = (page: Page, k: string, v: unknown) => page.evaluate(([k, v]) => ((globalThis as any)[k as string] = v), [k, v] as const);

test.beforeEach(async ({ page }) => {
  await openApp(page);
  await setMock(page, "__mockCountDelay", 600);
});

test("table tab: + counts the table with its filter, shows the count's progress, then the total until it runs again", async ({ page }) => {
  await treeItem(page, "users").first().dblclick();
  await expect(info(page)).toHaveText("500+ rows");
  await plus(page).click();
  // While it counts: the toolbar says so with ■, the status bar shows it as a run
  await expect(info(page)).toContainText("500+ rows");
  await expect(info(page)).toContainText("Counting…");
  await expect(stop(page)).toBeVisible();
  await expect(status(page)).toContainText("Counting rows…");
  await expect(info(page)).toHaveText("500 of 1,234,567 rows");
  await expect(status(page)).toContainText("1,234,567 rows counted");
  await expect(plus(page)).toHaveCount(0);
  expect(await counted(page)).toEqual([expect.objectContaining({ table: { schema: "public", table: "users", filter: "" } })]);

  // A filter (with a quote): counted with it; the reload cleared the total first
  const where = work(page).getByRole("combobox", { name: "WHERE", exact: true });
  await where.fill("user_name like 'O''Brien%'");
  await where.press("Enter");
  await expect(info(page)).toHaveText("500+ rows");
  await plus(page).click();
  await expect(info(page)).toHaveText("500 of 48,213 rows");
  expect((await counted(page))[1].table).toEqual({ schema: "public", table: "users", filter: "user_name like 'O''Brien%'" });
});

test("console result: the + counts its statement; ■ and ⌘F2 stop the count, a failure says why and the + stays", async ({ page }) => {
  await openConsole(page);
  await typeSql(page, "select * from users");
  await page.keyboard.press("Meta+Enter");
  await expect(info(page)).toHaveText("500+ rows");

  // ■ on the toolbar
  await setMock(page, "__mockCountDelay", 10_000);
  await plus(page).click();
  await stop(page).click();
  await expect(status(page)).toContainText("Count cancelled");
  await expect(plus(page)).toBeVisible();
  // ⌘F2 in the grid
  await work(page).getByRole("gridcell", { name: "user_1", exact: true }).click();
  await plus(page).click();
  await expect(stop(page)).toBeVisible();
  await page.keyboard.press("Meta+F2");
  await expect(status(page)).toContainText("Count cancelled");
  await expect(plus(page)).toBeVisible();
  // The console's statement, not a table: no table sent
  expect((await counted(page)).map((c: any) => c.table)).toEqual([null, null]);

  // A failure: why, in the status bar, and the + stays
  const why = "Couldn't count the rows: counting runs it again, and it isn't a plain read (it calls a function with side effects such as nextval, or locks rows with FOR UPDATE, LOCK IN SHARE MODE …)";
  await setMock(page, "__mockCountDelay", 100);
  await setMock(page, "__mockCountError", why);
  await plus(page).click();
  await expect(status(page)).toContainText("Couldn't count the rows: counting runs it again");
  await expect(info(page)).toHaveText("500+ rows");
  await expect(plus(page)).toBeVisible();

  // Counted, then run again: the total goes with the old result
  await setMock(page, "__mockCountError", undefined);
  await plus(page).click();
  await expect(info(page)).toHaveText("500 of 1,234,567 rows");
  await page.locator(".monaco-editor").first().click();
  await page.keyboard.press("Meta+Enter");
  await expect(info(page)).toHaveText("500+ rows");
  await expect(plus(page)).toBeVisible();
});

test("⇧⌘A › Count Rows counts the focused tab's result", async ({ page }) => {
  await treeItem(page, "users").first().dblclick();
  await expect(info(page)).toHaveText("500+ rows");
  await page.keyboard.press("Meta+Shift+A");
  await page.keyboard.type("Count Rows");
  await page.keyboard.press("Enter");
  await expect(info(page)).toHaveText("500 of 1,234,567 rows");
});

test("the + is a button the keyboard reaches; with every row loaded there is none", async ({ page }) => {
  await openConsole(page);
  await typeSql(page, "select * from users");
  await page.keyboard.press("Meta+Enter");
  await plus(page).focus();
  await page.keyboard.press("Enter");
  await expect(info(page)).toHaveText("500 of 1,234,567 rows");
  // All rows loaded: no + and no button (the mock's second page is its last)
  await page.locator(".monaco-editor").first().click();
  await page.keyboard.press("Meta+Enter");
  await expect(info(page)).toHaveText("500+ rows");
  await work(page).locator(".grid-scroll").first().evaluate((el) => (el.scrollTop = el.scrollHeight));
  await expect(info(page)).toHaveText("620 rows");
  await expect(plus(page)).toHaveCount(0);
});
