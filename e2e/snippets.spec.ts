import type { Page } from "@playwright/test";
import { dialog, editor, expect, openApp, openConsole, runAll, status, test, typeSql } from "./app";

// #288: a snippet keeps the statement as written (its :name parameters), saved from Query History or from the console
const params = (page: Page) => dialog(page).filter({ has: page.locator(".ui-modal-title", { hasText: /^Parameters$/ }) });
const nameDialog = (page: Page) => dialog(page).filter({ has: page.locator(".ui-modal-title", { hasText: /^Snippet name$/ }) });

/** Records what snippet_save is sent from now on */
async function spySnippets(page: Page) {
  await page.evaluate(() => {
    const w = window as any;
    const orig = w.__TAURI_INTERNALS__.invoke;
    w.__saved = [];
    w.__TAURI_INTERNALS__.invoke = (cmd: string, args: any) => (cmd === "snippet_save" && w.__saved.push(args.snippet.sql), orig(cmd, args));
  });
  return () => page.evaluate(() => (window as any).__saved as string[]);
}

/** Name the snippet in the Snippet name dialog and save it */
async function nameIt(page: Page, name: string) {
  await nameDialog(page).getByRole("textbox").fill(name);
  await page.keyboard.press("Enter");
  await expect(nameDialog(page)).toHaveCount(0);
}

/** The editor's context menu (open) › Save as Snippet…: pointed at, then ↩ (Monaco ignores a click right after the menu opens) */
async function saveFromMenu(page: Page) {
  const item = page.getByRole("menuitem", { name: /Save as Snippet…/ });
  await item.hover();
  await expect(item.locator("xpath=..")).toHaveClass(/focused/);
  await page.keyboard.press("Enter");
}

test.beforeEach(async ({ page }) => {
  page.on("pageerror", (e) => {
    throw e;
  });
});

test("Save as Snippet from History keeps :id, and running the snippet asks for it", async ({ page }) => {
  await openApp(page);
  await openConsole(page);
  const saved = await spySnippets(page);
  await typeSql(page, "select * from users where id = :id");
  await runAll(page);
  await params(page).getByRole("textbox").fill("42");
  await page.keyboard.press("Enter");
  await expect(params(page)).toHaveCount(0);

  await page.keyboard.press("Meta+Alt+E");
  const hist = dialog(page);
  // The list shows what ran
  await expect(hist.locator(".hist-list")).toContainText("select * from users where id = 42");
  await hist.getByRole("button", { name: "Save as Snippet…" }).click();
  await expect(nameDialog(page).getByRole("textbox")).toHaveValue("select * from users where id = :id");
  await nameIt(page, "user by id");
  expect(await saved()).toEqual(["select * from users where id = :id"]);

  // The Snippets tab has it: paste it into the emptied console and run it
  await expect(hist.getByRole("tab", { name: /Snippets/ })).toHaveAttribute("aria-selected", "true");
  await hist.getByText("user by id").dblclick();
  await expect(hist).toHaveCount(0);
  await expect(editor(page)).toContainText("select * from users where id = :id");
  await runAll(page);
  await expect(params(page).locator(".ui-field-label")).toHaveText([":id"]);
  await page.keyboard.press("Escape");
});

test("the console's context menu saves the selection, or the statement at the caret, as written", async ({ page }) => {
  await openApp(page);
  await openConsole(page);
  const saved = await spySnippets(page);
  await typeSql(page, "select 1;\nselect * from orders where user_id = :uid;\nselect 3;");
  // Caret in the second statement, no selection
  await editor(page).locator(".view-line").nth(1).click();
  await editor(page).locator(".view-line").nth(1).click({ button: "right" });
  await saveFromMenu(page);
  await nameIt(page, "at caret");
  // A selection: "select 3"
  await editor(page).locator(".view-line").nth(2).click();
  await page.keyboard.press("Home");
  await page.keyboard.press("Shift+End");
  await editor(page).locator(".view-line").nth(2).locator("span span").first().click({ button: "right" });
  await saveFromMenu(page);
  await nameIt(page, "selected");
  expect(await saved()).toEqual(["select * from orders where user_id = :uid", "select 3;"]);
  await expect(status(page)).toHaveText(/Snippet saved/);
});
