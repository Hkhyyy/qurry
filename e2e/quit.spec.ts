import type { Page } from "@playwright/test";
import { expect, openApp, openConsole, runAll, test, typeSql, work } from "./app";

// #262: quitting (closing the window, ⌘Q, installing an update: all through readyToQuit) while statements run asks first, in one
// question; the app then cancels them on the servers as it ends (AppState::cancel_running). In the mock, readyToQuit is reached
// through the update's Install, right after its download
const restart = (page: Page) => page.getByRole("dialog").getByRole("button", { name: "Update & Restart" });
const question = (page: Page) => page.getByRole("dialog").filter({ hasText: "still running" });

async function install(page: Page) {
  await page.locator(".statusbar").getByText("⬆ v0.1.2 available").click();
  await restart(page).click();
}

test("quitting while a statement runs asks: Escape keeps it running, Quit goes on", async ({ page }) => {
  await openApp(page);
  await openConsole(page);
  await typeSql(page, "select pg_sleep(30)");
  await runAll(page);
  await expect(work(page).getByRole("button", { name: /Cancel/ }).first()).toBeVisible();
  await install(page);
  const quit = question(page);
  await expect(quit).toContainText("1 statement is still running: quitting stops it.");
  // A sleep changes no data: nothing to roll back
  await expect(quit).not.toContainText("change data");
  await expect(quit.getByRole("button")).toHaveText(["Cancel", "Quit"]);
  // Stopping a read changes nothing: Quit isn't a danger button and has the focus; Escape keeps the statement running
  await expect(quit.getByRole("button", { name: "Quit", exact: true })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(quit).toHaveCount(0);
  await expect(restart(page)).toBeEnabled();
  // Again, and Quit: the install goes on (the mock's fails, as it can't restart)
  await restart(page).click();
  await question(page).getByRole("button", { name: "Quit", exact: true }).click();
  await expect(page.getByRole("dialog").getByText("Update failed: mock")).toBeVisible();
});

test("a running statement that isn't a plain read says what stopping it does; one question with the open transaction", async ({ page }) => {
  await openApp(page);
  await openConsole(page);
  await typeSql(page, "update users set user_name = 'x' where id = 1 and pg_sleep(30) is not null");
  await runAll(page);
  await install(page);
  const quit = question(page);
  await expect(quit).toContainText("1 statement is still running: quitting stops it. It may change data: what it has done so far is rolled back.");
  await expect(quit.getByRole("button")).toHaveText(["Cancel", "Quit"]);
  // A change: Cancel has the focus, so Enter quits nothing
  await expect(quit.getByRole("button", { name: "Cancel" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(quit).toHaveCount(0);
});

test("nothing running: installing asks nothing", async ({ page }) => {
  await openApp(page);
  await install(page);
  await expect(page.getByRole("dialog").getByText("Update failed: mock")).toBeVisible();
  await expect(question(page)).toHaveCount(0);
});
