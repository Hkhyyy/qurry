import type { Page } from "@playwright/test";
import { dialog, editor, expect, openApp, openConsole, settingsRow, settingsTree, test, treeItem, work } from "./app";

const treeItemDb0 = (page: Page) => treeItem(page, "db0 7");

// ⌃← ⌃→ switch the macOS Space (a mouse gesture may send them); an arrow with ⌃ ⌘ ⌥ that is no command of the list, tree or tabs
// it lands in moves nothing there and isn't taken from the system (#291)

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => window.addEventListener("keydown", (e) => ((window as any).__lastKey = e), true));
  await openApp(page);
});

// No ⌃← or ⌘←: Playwright's WebKit takes them unprevented as Back, to the about:blank it opened before the app (the app has no history)
const MOD_ARROWS = ["Control+ArrowRight", "Control+ArrowDown", "Control+ArrowUp", "Alt+ArrowRight", "Alt+ArrowLeft", "Alt+ArrowDown", "Meta+ArrowRight", "Meta+ArrowDown"];
const prevented = (page: Page) => page.evaluate(() => (window as any).__lastKey?.defaultPrevented as boolean);

/** Presses each arrow with ⌃ ⌥ ⌘: none is prevented, and `same` still holds after each */
async function leftAlone(page: Page, same: () => Promise<void>) {
  for (const k of MOD_ARROWS) {
    await page.keyboard.press(k);
    expect(await prevented(page), `${k} isn't prevented`).toBe(false);
    await same();
  }
}

test("Settings › pages tree: an arrow with ⌃ ⌥ ⌘ leaves the selected page; plain arrows still move", async ({ page }) => {
  await page.keyboard.press("Meta+Comma");
  await settingsTree(page).focus();
  await leftAlone(page, async () => {
    await expect(settingsRow(page, "Appearance")).toHaveAttribute("aria-selected", "true");
    await expect(settingsRow(page, "Appearance")).toHaveAttribute("aria-expanded", "true");
  });
  await page.keyboard.press("ArrowDown");
  expect(await prevented(page)).toBe(true);
  await expect(settingsRow(page, "Console")).toHaveAttribute("aria-selected", "true");
});

test("dialog tabs: an arrow with ⌃ ⌥ ⌘ stays on the tab; → still goes to the next", async ({ page }) => {
  await page.locator(".ws-explorer.on").getByTitle("Add Data Source").click();
  await page.getByRole("menuitem", { name: "New Data Source…" }).click();
  const general = dialog(page).getByRole("tab", { name: "General" });
  await general.focus();
  await leftAlone(page, () => expect(general).toHaveAttribute("aria-selected", "true"));
  await page.keyboard.press("ArrowRight");
  await expect(dialog(page).getByRole("tab", { name: /SSH\/SSL/ })).toHaveAttribute("aria-selected", "true");
});

test("query history: ⌃↓ ⌥↓ ⌘↓ leave the selected entry; ↓ moves it", async ({ page }) => {
  await openConsole(page);
  await page.evaluate(async () => {
    const { invoke } = (window as any).__TAURI_INTERNALS__ ?? {};
    for (let i = 0; i < 3; i++) await invoke("history_add", { connId: "dev", sql: `select ${i} as n` });
  });
  await editor(page).click();
  await page.keyboard.press("Meta+Alt+KeyE");
  const selected = dialog(page).locator(".hist-list .ui-list-item.selected");
  await expect(selected).toContainText("select 2 as n");
  await leftAlone(page, () => expect(selected).toContainText("select 2 as n"));
  await page.keyboard.press("ArrowDown");
  await expect(selected).toContainText("select 1 as n");
});

test("Redis terminal: ⌃↑ ⌥↑ ⌘↑ don't step the history; ↑ does", async ({ page }) => {
  await treeItemDb0(page).dblclick();
  await work(page).getByRole("tab", { name: "Terminal" }).click();
  const term = work(page).getByRole("textbox", { name: "Redis command" });
  await term.fill("GET missing");
  await page.keyboard.press("Escape");
  await page.keyboard.press("Enter");
  await expect(term).toHaveValue("");
  for (const k of ["Control+ArrowUp", "Alt+ArrowUp", "Meta+ArrowUp"]) {
    await page.keyboard.press(k);
    expect(await prevented(page), `${k} isn't prevented`).toBe(false);
    await expect(term).toHaveValue("");
  }
  await page.keyboard.press("ArrowUp");
  await expect(term).toHaveValue("GET missing");
});

// WebKit turns macOS Secure Event Input on while a password field has the focus; a dialog closed with the focus still in one (⎋, or a
// click on OK or Cancel, which doesn't take the focus in WebKit) blurs it first, so the focus never leaves the page inside a removed one
for (const how of ["Escape", "Cancel", "another tab"] as const)
  test(`a focused password field is blurred before it goes away (${how})`, async ({ page }) => {
    await page.locator(".ws-explorer.on").getByTitle("Add Data Source").click();
    await page.getByRole("menuitem", { name: "New Data Source…" }).click();
    const pw = dialog(page).getByLabel("Password", { exact: true });
    await pw.focus();
    await pw.evaluate((el) => el.addEventListener("blur", () => ((window as any).__pwBlurred = el.isConnected)));
    if (how === "Escape") await page.keyboard.press("Escape");
    // dispatchEvent: a click that leaves the focus where it is, as WebKit's on a button
    else if (how === "Cancel") await dialog(page).getByRole("button", { name: "Cancel" }).dispatchEvent("click");
    else await dialog(page).getByRole("tab", { name: /SSH\/SSL/ }).dispatchEvent("click");
    await expect(pw).toHaveCount(0);
    expect(await page.evaluate(() => (window as any).__pwBlurred), "blurred while still in the page").toBe(true);
    expect(await page.evaluate(() => document.activeElement?.getAttribute("type"))).not.toBe("password");
  });
