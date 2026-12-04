import type { Page } from "@playwright/test";
import { asIpc, dialog, expect, menuItem, openApp, openConsole, runAll, tabStrips, test, treeItem, typeSql, work } from "./app";

// #251: closing a tab, reloading a table, running a console again or deleting a workspace with pending grid edits asks first: Submit,
// Discard or Cancel, one question for every tab it concerns (quitting asks the same through readyToQuit)
const info = (page: Page) => work(page).locator(".tb-info").first();
const submitted = (page: Page) => page.evaluate(() => ((window as any).__mockSubmitted ?? []) as string[]);
const button = (page: Page, name: string) => dialog(page).getByRole("button", { name, exact: true });

/** The shown grid's row 2 user_name → `text` */
async function edit(page: Page, text: string) {
  await work(page).getByRole("gridcell", { name: "user_2", exact: true }).click();
  await page.keyboard.press("Enter");
  await page.keyboard.press("ControlOrMeta+A");
  await page.keyboard.type(text);
  await page.keyboard.press("Enter");
  await expect(info(page)).toContainText("1 pending");
}

test.beforeEach(async ({ page }) => {
  await openApp(page);
  // A run again (Reload, a Submit's reload) is a new result, as through IPC
  await asIpc(page);
  await treeItem(page, "users").first().dblclick();
  await expect(work(page).getByRole("gridcell", { name: "user_1", exact: true })).toBeVisible();
});

test("⌘w on a table with an edit asks; Cancel keeps it, Discard closes, Submit saves and closes", async ({ page }) => {
  await edit(page, "CHANGED_X");
  await page.keyboard.press("Meta+W");
  await expect(dialog(page).locator(".ui-modal-title")).toHaveText("Pending changes");
  await expect(dialog(page)).toContainText("1 pending change is not saved to the database. Submit or discard it before closing?");
  // Cancel has the focus: Enter changes nothing
  await expect(button(page, "Cancel")).toBeFocused();
  await expect(dialog(page).getByRole("button")).toHaveText(["Cancel", "Discard", "Submit"]);
  await button(page, "Cancel").click();
  await expect.poll(() => tabStrips(page)).toEqual(["users"]);
  await expect(info(page)).toContainText("1 pending");

  await page.getByRole("tab", { name: /users/ }).locator(".tab-close, [aria-label^=Close]").first().click();
  await button(page, "Submit").click();
  await expect.poll(() => submitted(page)).toEqual(["UPDATE public.users SET user_name = 'CHANGED_X' WHERE id = '2';"]);
  await expect.poll(() => tabStrips(page)).toEqual([""]);

  await treeItem(page, "users").first().dblclick();
  await edit(page, "OTHER");
  await page.getByRole("tab", { name: /users/ }).click({ button: "middle" });
  await button(page, "Discard").click();
  await expect.poll(() => tabStrips(page)).toEqual([""]);
  expect(await submitted(page)).toHaveLength(1);
});

test("Close Other Tabs: one question for both tables; Submit saves each and closes them", async ({ page }) => {
  await edit(page, "IN_USERS");
  await treeItem(page, "contracts").first().dblclick();
  await expect.poll(() => tabStrips(page)).toEqual(["users | contracts"]);
  await edit(page, "IN_CONTRACTS");
  await treeItem(page, "payments").first().dblclick();
  await page.getByRole("tab", { name: /payments/ }).click({ button: "right" });
  await menuItem(page, "Close Other Tabs").click();
  await expect(dialog(page)).toContainText("2 pending changes are not saved to the database. Submit or discard them before closing?");
  await expect(dialog(page).locator(".ui-detail-text")).toHaveText(["users", "contracts"]);
  await button(page, "Submit").click();
  await expect.poll(() => tabStrips(page)).toEqual(["payments"]);
  expect(await submitted(page)).toEqual(["UPDATE public.users SET user_name = 'IN_USERS' WHERE id = '2';", "UPDATE public.contracts SET user_name = 'IN_CONTRACTS' WHERE id = '2';"]);
});

test("a Submit that fails says why and closes nothing; the tab keeps its edits", async ({ page }) => {
  await page.evaluate(() => ((window as any).__mockSequenceBehind = true));
  await work(page).getByRole("button", { name: /^Add Row/ }).click();
  await expect(info(page)).toContainText("1 pending");
  await page.keyboard.press("Meta+W");
  await button(page, "Submit").click();
  await expect(dialog(page).locator(".ui-modal-title")).toHaveText("Submit failed");
  await expect(dialog(page)).toContainText('users: error returned from database: duplicate key value violates unique constraint "users_pkey"');
  await dialog(page).getByRole("button", { name: "OK" }).click();
  await expect.poll(() => tabStrips(page)).toEqual(["users"]);
  await expect(info(page)).toContainText("1 pending");
});

test("Reload asks; Cancel keeps the edit, Submit saves it and reloads", async ({ page }) => {
  await edit(page, "CHANGED_X");
  const reload = work(page).getByRole("button", { name: /^Reload/ }).first();
  await reload.click();
  await expect(dialog(page)).toContainText("Submit or discard it before reloading?");
  await button(page, "Cancel").click();
  await expect(info(page)).toContainText("1 pending");
  await reload.click();
  await button(page, "Submit").click();
  await expect.poll(() => submitted(page)).toEqual(["UPDATE public.users SET user_name = 'CHANGED_X' WHERE id = '2';"]);
  await expect(info(page)).not.toContainText("pending");
});

test("Reload, Discard: the rows as loaded, no edit", async ({ page }) => {
  await edit(page, "CHANGED_X");
  await work(page).getByRole("button", { name: /^Reload/ }).first().click();
  await button(page, "Discard").click();
  await expect(info(page)).not.toContainText("pending");
  await expect(work(page).getByRole("gridcell", { name: "user_2", exact: true })).toBeVisible();
  expect(await submitted(page)).toEqual([]);
});

test("a console in Manual mode with an edit: one question that can only discard, saying the transaction rolls back", async ({ page }) => {
  await page.evaluate(() => ((globalThis as any).__mockManual = true));
  await openConsole(page);
  await work(page).getByTitle("Transaction Mode", { exact: true }).click();
  await page.getByRole("menuitem", { name: /Manual/ }).click();
  await work(page).locator(".monaco-editor").first().click();
  await typeSql(page, "select * from users");
  await runAll(page);
  await work(page).getByRole("gridcell", { name: "user_2", exact: true }).click();
  await page.keyboard.press("Meta+Alt+KeyN");
  await expect(info(page)).toContainText("1 pending");
  await page.getByRole("tab", { name: /^console/ }).click({ button: "middle" });
  await expect(dialog(page)).toHaveCount(1);
  await expect(dialog(page)).toContainText("1 pending change is not saved to the database. Discard it before closing?");
  await expect(dialog(page)).toContainText("A console has uncommitted changes: closing rolls them back.");
  await expect(dialog(page).getByRole("button")).toHaveText(["Cancel", "Discard"]);
  await button(page, "Discard").click();
  await expect(page.getByRole("tab", { name: /^console/ })).toHaveCount(0);
  expect(await submitted(page)).toEqual([]);
});

test("deleting a workspace whose table has an edit asks once, with Submit", async ({ page }) => {
  await page.getByRole("button", { name: "New Workspace" }).click();
  await page.keyboard.press("Enter");
  await page.getByRole("button", { name: /Default$/ }).click();
  await edit(page, "CHANGED_X");
  await page.getByRole("button", { name: /Default$/ }).click({ button: "right" });
  await menuItem(page, /^Delete/).click();
  await expect(dialog(page)).toContainText("Submit or discard it before deleting the workspace?");
  await button(page, "Discard").click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByRole("button", { name: /Default$/ })).toHaveCount(0);
});

/** From now on `cmd` answers `ms` later (a slow database) */
const slow = (page: Page, cmd: string, ms: number) =>
  page.evaluate(
    ([cmd, ms]) => {
      const w = window as any;
      const orig = w.__TAURI_INTERNALS__.invoke;
      w.__TAURI_INTERNALS__.invoke = async (c: string, args: unknown) => (c === cmd && (await new Promise((r) => setTimeout(r, ms as number))), orig(c, args));
    },
    [cmd, ms] as const,
  );

test("a second ⌘w while the first Submit saves asks nothing and sends nothing again", async ({ page }) => {
  await slow(page, "submit_edits", 1500);
  await edit(page, "CHANGED_X");
  await page.keyboard.press("Meta+W");
  await button(page, "Submit").click();
  await page.keyboard.press("Meta+W");
  await expect(dialog(page)).toHaveCount(0);
  await expect.poll(() => tabStrips(page)).toEqual([""]);
  await page.waitForTimeout(300);
  expect(await submitted(page)).toEqual(["UPDATE public.users SET user_name = 'CHANGED_X' WHERE id = '2';"]);
});

test("switching a console's database asks first, and Submit sends the edits to the database they were read from", async ({ page }) => {
  await openConsole(page);
  await typeSql(page, "select * from users");
  await runAll(page);
  await work(page).getByRole("gridcell", { name: "user_2", exact: true }).click();
  await page.keyboard.press("Meta+Alt+KeyN");
  await expect(info(page)).toContainText("1 pending");
  const targets = await page.evaluate(() => {
    const w = window as any;
    const orig = w.__TAURI_INTERNALS__.invoke;
    w.__targets = [];
    w.__TAURI_INTERNALS__.invoke = (c: string, a: any) => (c === "submit_edits" && w.__targets.push(a.id), orig(c, a));
  }).then(() => () => page.evaluate(() => (window as any).__targets as string[]));
  const db = work(page).getByTitle("Database", { exact: true });
  await db.selectOption("shop_app_test");
  await expect(dialog(page)).toContainText("Submit or discard it before switching the database?");
  await button(page, "Cancel").click();
  await expect(db).toHaveValue("shop_app");
  await expect(info(page)).toContainText("1 pending");
  await db.selectOption("shop_app_test");
  await button(page, "Submit").click();
  await expect.poll(targets).toEqual(["dev"]);
  await expect(db).toHaveValue("shop_app_test");
});

test("an edit made before a load-more that answers while another workspace is shown is still there, and asked about", async ({ page }) => {
  await page.getByRole("button", { name: "New Workspace" }).click();
  await page.keyboard.press("Enter");
  await page.getByRole("button", { name: /Default$/ }).click();
  await openConsole(page);
  await typeSql(page, "select * from users");
  await runAll(page);
  await work(page).getByRole("gridcell", { name: "user_2", exact: true }).click();
  await page.keyboard.press("Meta+Alt+KeyN");
  await expect(info(page)).toContainText("1 pending");
  await slow(page, "fetch_more", 1000);
  await work(page).locator(".grid-scroll").first().evaluate((el) => (el.scrollTop = el.scrollHeight));
  await page.getByRole("button", { name: /Workspace 2$/ }).click();
  await page.waitForTimeout(1500);
  await page.getByRole("button", { name: /Default$/ }).click();
  await expect(info(page)).toHaveText("620 rows · 1 pending");
  await page.getByRole("tab", { name: /^console/ }).click({ button: "middle" });
  await expect(dialog(page)).toContainText("1 pending change is not saved to the database.");
});
