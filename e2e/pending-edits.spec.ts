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
  await page.keyboard.press("Meta+A");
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
