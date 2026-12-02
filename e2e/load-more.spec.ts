import type { Page } from "@playwright/test";
import { errorDetails, expect, openApp, openConsole, resultTabs, runAll, test, treeItem, typeSql, work } from "./app";

// Loading more rows fails (#157: the core asks to run the query again after a reconnect): one line below the grid with its Details
// and Run again, which runs it again and gives the keys back to the grid (#240)
const ERR =
  "the data source reconnected and the old session had a setting (it ran SET). Run the query again to load more rows. A new connection doesn't have it. A data source reconnects when its settings are saved, it is disconnected or dropped for being idle, or its connection is lost; the result's session ended with the old connection.";

const failLoads = (page: Page, e: string | null) => page.evaluate((x) => ((globalThis as any).__mockFetchMoreError = x ?? undefined), e);
const grid = (page: Page) => work(page).locator(".grid-scroll").first();
/** Scroll the visible grid to its end, which loads more rows */
const scrollToEnd = (page: Page) => grid(page).evaluate((el) => (el.scrollTop = el.scrollHeight));
const notice = (page: Page) => work(page).locator(".grid-more-error-row");
const pos = (page: Page) => page.locator(".statusbar .ui-status-item").filter({ hasText: /^Row / });

/** The reason and what to do in one line (not cut), below the scrolling rows and covering none, the rest in its Details (#240) */
async function reasonBelowTheGrid(page: Page) {
  await expect(notice(page).locator(".ui-err-text")).toHaveText("Couldn't load more rows: the data source reconnected and the old session had a setting (it ran SET). Run the query again to load more rows.");
  const text = notice(page).locator(".ui-err-text");
  expect(await text.evaluate((el) => el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight + 1)).toBe(true);
  const rows = (await grid(page).boundingBox())!;
  const box = (await notice(page).boundingBox())!;
  expect(box.y).toBeGreaterThanOrEqual(rows.y + rows.height - 1);
  const details = await errorDetails(page, notice(page));
  await expect(details).toContainText(ERR.split(". ").slice(2).join(". "));
  await page.keyboard.press("Escape");
  await expect(details).toHaveCount(0);
}

/** Run again: the reason goes, and the grid has the keys right away */
async function runAgain(page: Page) {
  await failLoads(page, null);
  await notice(page).getByRole("button", { name: "Run again" }).click();
  await expect(notice(page)).toHaveCount(0);
  await expect(grid(page)).toBeFocused();
}

test.beforeEach(async ({ page }) => {
  await openApp(page);
  await failLoads(page, ERR);
});

test("table data: the reason shows in full below the grid, and Run again reloads it with the keys in the grid", async ({ page }) => {
  await treeItem(page, "users").first().dblclick();
  await work(page).getByRole("gridcell", { name: "user_1", exact: true }).click();
  await scrollToEnd(page);
  await reasonBelowTheGrid(page);
  await runAgain(page);
  // The reloaded rows keep the cell cursor: ↓ moves it
  await expect(pos(page)).toHaveText(/^Row 1, /);
  await page.keyboard.press("ArrowDown");
  await expect(pos(page)).toHaveText(/^Row 2, /);
});

test("console result: the reason shows in full below the grid, and Run again runs the statement with the keys in the new grid", async ({ page }) => {
  await openConsole(page);
  await typeSql(page, "select * from users");
  await page.keyboard.press("Meta+Enter");
  await work(page).getByRole("gridcell", { name: "user_1", exact: true }).click();
  await scrollToEnd(page);
  await reasonBelowTheGrid(page);
  await runAgain(page);
  // The new result's grid takes the grid's keys (its Find), not the editor
  await page.keyboard.press("Meta+F");
  await expect(work(page).locator(".grid-find input")).toBeFocused();
  await page.keyboard.press("Escape");
  // The new result loads more again
  await scrollToEnd(page);
  await expect(work(page).locator(".tb-info").first()).toHaveText("620 rows");
});

test("a page shorter than Page size that has more (#194: the core's byte budget) keeps loading to the last", async ({ page }) => {
  await failLoads(page, null);
  await openConsole(page);
  await typeSql(page, "select * from logs_demo");
  await page.keyboard.press("Meta+Enter");
  const info = work(page).locator(".tb-info").first();
  await expect(info).toHaveText("150+ rows");
  await scrollToEnd(page);
  await expect(info).toHaveText("300+ rows");
  await scrollToEnd(page);
  await expect(info).toHaveText("450 rows");
  await scrollToEnd(page);
  await expect(work(page).getByRole("gridcell", { name: "450", exact: true })).toBeVisible();
});

// A result that isn't the last of a run (#239): each result tab loads its own rows by the id the core keeps it by, and one the
// core says can't load more any more shows why at once, its + no button to count
test("a run of several statements: each result tab loads its own rows", async ({ page }) => {
  await failLoads(page, null);
  await openConsole(page);
  await typeSql(page, "select * from users;\nselect * from users where id > 0;");
  await runAll(page);
  await expect(resultTabs(page)).toHaveCount(3);
  const info = work(page).locator(".tb-info");
  for (const n of [1, 2]) {
    await resultTabs(page).nth(n).click();
    // The grid shows the tab at the place it was scrolled to: the second loads as it shows at the end
    await scrollToEnd(page);
    await expect(info).toHaveText("620 rows");
  }
  const asked = await page.evaluate(() => (globalThis as any).__mockFetchMoreFor as number[]);
  expect(asked).toHaveLength(2);
  expect(asked[0]).not.toBe(asked[1]);
});

test("an earlier result that can't load more says why at once, and its + doesn't count", async ({ page }) => {
  await failLoads(page, null);
  const why = "it was read in a transaction that changed data. Run it again on its own to load more rows. Its cursor ended when the next statement ran (COMMIT). Another connection doesn't see that transaction's changes.";
  await page.evaluate((w) => ((globalThis as any).__mockEndedWhy = w), why);
  await openConsole(page);
  await typeSql(page, "select * from users;\ncommit;");
  await runAll(page);
  await resultTabs(page).nth(1).click();
  await expect(notice(page).locator(".ui-err-text")).toHaveText("Couldn't load more rows: it was read in a transaction that changed data. Run it again on its own to load more rows.");
  await expect(await errorDetails(page, notice(page))).toContainText("Another connection doesn't see that transaction's changes.");
  await page.keyboard.press("Escape");
  await expect(work(page).locator(".tb-info").first()).toHaveText("500+ rows");
  await expect(work(page).locator(".ui-rowcount-more")).toHaveCount(0);
  await scrollToEnd(page);
  await expect(work(page).locator(".tb-info").first()).toHaveText("500+ rows");
  expect(await page.evaluate(() => (globalThis as any).__mockFetchMoreCalls ?? 0)).toBe(0);
});
