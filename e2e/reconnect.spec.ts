import { errorDetails, expect, openApp, test, treeItem } from "./app";
import type { Page } from "@playwright/test";

// #135: a table tab opens at once and loads inside it; while its source reconnects, the status bar's running indicator and a toast
// (bottom right) say so with the time, Cancel stops the load, and a failure keeps the reason with Retry. The mock's
// window.__mockReconnect makes [DEV] shop_app reconnect (src/lib/mock.ts)
// [DEV] shop_app's public.users, listed before a test makes the source reconnect: the explorer lists the sources' tables one by one,
// and the first "users" in the tree may be [MySQL] shop's, which never reconnects (#283)
const users = (page: Page) => page.locator('.ws-explorer.on [role="treeitem"][data-node^="dev|"][data-node$="|public|users"]');
test.beforeEach(async ({ page }) => {
  await openApp(page);
  await expect(users(page)).toBeVisible();
});

const reconnect = (page: Page, r: { fail?: string; own?: boolean; after?: number; listFor?: number } | null) => page.evaluate((r) => ((window as any).__mockReconnect = r && { id: "dev", ...r }), r);
const toast = (page: Page) => page.locator(".ui-toast");
const running = (page: Page) => page.locator(".statusbar .running-bar");
const tableBody = (page: Page) => page.locator(".work-layer:visible .table-body");
const WAITING = /^Reconnecting \[DEV\] shop_app through SSH… \d+\.\d s/;

test("a table tab opens at once with Loading…; a reconnect shows in the status bar and the toast, and Cancel ends the load", async ({ page }) => {
  await reconnect(page, {});
  await users(page).dblclick();
  await expect(page.getByRole("tab", { name: /users/ })).toBeVisible();
  await expect(tableBody(page).getByText("Loading…", { exact: true })).toBeVisible();
  await expect(toast(page)).toHaveText(new RegExp(WAITING.source + "Cancel$"));
  await expect(running(page)).toContainText(WAITING);
  await expect(toast(page)).toHaveAttribute("role", "status");

  // Bottom right, above the status bar; the same size while the time ticks
  const [t, bar, vw] = [await toast(page).boundingBox(), await page.locator(".statusbar").boundingBox(), page.viewportSize()!.width];
  expect(Math.round(vw - (t!.x + t!.width))).toBe(12);
  expect(Math.round(bar!.y - (t!.y + t!.height))).toBe(10);
  expect(t!.width).toBe(380);
  await page.waitForTimeout(1200);
  expect(await toast(page).boundingBox()).toEqual(t);

  await toast(page).getByRole("button", { name: "Cancel" }).click();
  await expect(toast(page)).toHaveText("Cancelled while reconnecting [DEV] shop_app through SSH.×");
  await expect(running(page)).toHaveCount(0);
  await expect(tableBody(page).getByText("Loading…", { exact: true })).toHaveCount(0);
  await expect(page.locator(".statusbar")).toContainText("Cancelled while reconnecting [DEV] shop_app through SSH.");
  await toast(page).getByRole("button", { name: "Close" }).click();
  await expect(toast(page)).toHaveCount(0);
});

test("a failed reconnect keeps the reason and Retry; Retry loads the table", async ({ page }) => {
  const reason = "SSH connect timeout: bastion.example.com:22 didn't answer within 10s. Check the SSH server, then run it again.";
  await reconnect(page, { fail: reason, after: 1800 });
  await users(page).dblclick();
  await expect(toast(page)).toContainText(WAITING);
  await expect(toast(page)).toHaveAttribute("role", "alert");
  await expect(toast(page)).toContainText("Couldn't reconnect [DEV] shop_app through SSH");
  // The reason's first sentence; what to do is in its Details (#240)
  await expect(toast(page).locator(".ui-err-text")).toHaveText(reason);
  await expect(await errorDetails(page, toast(page).locator(".ui-err"))).toContainText("Check the SSH server, then run it again.");
  await page.keyboard.press("Escape");
  await expect(page.locator(".statusbar")).toContainText(`Couldn't reconnect [DEV] shop_app through SSH: ${reason}`);
  await expect(tableBody(page).getByText("Loading…", { exact: true })).toHaveCount(0);

  await reconnect(page, null);
  await toast(page).getByRole("button", { name: "Retry" }).click();
  await expect(toast(page)).toHaveCount(0);
  await expect(page.locator(".statusbar")).toContainText(/rows retrieved/);
  await expect(tableBody(page).getByText("Loading…", { exact: true })).toHaveCount(0);
});

// #284: the core can say it couldn't reconnect before the first poll sees the source reconnect (SSH refusing at once); `after: 0`
// fails at once. Told by the error itself, it is the failed reconnect with Retry, not the table's own error
test("a reconnect that fails before any poll sees it still shows the reason and Retry, not the table's own error", async ({ page }) => {
  const reason = "SSH connect failed: Connection refused (os error 61)";
  await reconnect(page, { fail: reason, after: 0 });
  await users(page).dblclick();
  await expect(toast(page)).toContainText("Couldn't reconnect [DEV] shop_app through SSH");
  await expect(toast(page).locator(".ui-err-text")).toHaveText(reason);
  await expect(page.locator(".statusbar")).toContainText(`Couldn't reconnect [DEV] shop_app through SSH: ${reason}`);
  await expect(page.locator(".statusbar")).not.toContainText("Read-only");
  await expect(tableBody(page).getByText("Loading…", { exact: true })).toHaveCount(0);

  await reconnect(page, null);
  await toast(page).getByRole("button", { name: "Retry" }).click();
  await expect(toast(page)).toHaveCount(0);
  await expect(page.locator(".statusbar")).toContainText(/rows retrieved/);
});

test("an explorer list whose reconnect fails at once shows the reason and Retry too", async ({ page }) => {
  await reconnect(page, { fail: "SSH connect failed: Connection refused (os error 61)", after: 0 });
  await treeItem(page, "billing").click();
  await page.keyboard.press("ArrowRight");
  await expect(toast(page)).toContainText("Couldn't reconnect [DEV] shop_app through SSH");
  await reconnect(page, null);
  await toast(page).getByRole("button", { name: "Retry" }).click();
  await expect(toast(page)).toHaveCount(0);
  await expect(page.locator(".ws-explorer.on .tree-status")).toHaveCount(0);
});

test("an explorer list waiting on a reconnect shows only Loading… in the tree; Cancel ends it there too", async ({ page }) => {
  await reconnect(page, {});
  await treeItem(page, "billing").click();
  await page.keyboard.press("ArrowRight");
  await expect(page.locator(".ws-explorer.on .tree-status")).toHaveText("Loading…");
  await expect(toast(page)).toContainText(WAITING);
  await toast(page).getByRole("button", { name: "Cancel" }).click();
  await expect(page.locator(".ws-explorer.on .tree-status .ui-err-text")).toHaveText("Cancelled while reconnecting [DEV] shop_app through SSH");
});

const stop = (page: Page) => page.locator(".work-layer:visible").getByTitle(/^Cancel/);
const reload = (page: Page) => page.locator(".work-layer:visible").getByTitle(/^Reload Page/);

test("the table tab's own Cancel before a reconnect shows ends its load, and its rows never load", async ({ page }) => {
  // Never listed as reconnecting, so no toast comes: the toast shows at the first poll, which can be any moment of the first second
  // (the poll may already run for the explorer's loads), and a Cancel while it shows cancels the reconnect and leaves its toast (#201)
  await reconnect(page, { listFor: 0 });
  await users(page).dblclick();
  await expect(tableBody(page).getByText("Loading…", { exact: true })).toBeVisible();
  await stop(page).click();
  await expect(tableBody(page).getByText("Loading…", { exact: true })).toHaveCount(0);
  await expect(page.locator(".statusbar")).toContainText("Cancelled");
  await reconnect(page, null);
  await page.waitForTimeout(1500);
  await expect(page.locator(".statusbar")).not.toContainText(/rows retrieved/);
  await expect(toast(page)).toHaveCount(0);
});

test("the table tab's own Cancel while the toast says its source reconnects cancels that reconnect", async ({ page }) => {
  await reconnect(page, {});
  await users(page).dblclick();
  await expect(toast(page)).toContainText(WAITING);
  await stop(page).click();
  await expect(toast(page)).toHaveText("Cancelled while reconnecting [DEV] shop_app through SSH.×");
  await expect(tableBody(page).getByText("Loading…", { exact: true })).toHaveCount(0);
});

test("Reload of a table tab left without its metadata goes through the same load: the reconnect shows, and its Cancel ends it", async ({ page }) => {
  await reconnect(page, {});
  await users(page).dblclick();
  await expect(toast(page)).toContainText(WAITING);
  await toast(page).getByRole("button", { name: "Cancel" }).click();
  await toast(page).getByRole("button", { name: "Close" }).click();
  // No primary key yet: Reload loads the metadata again, waiting on the reconnect as the first load did
  await reload(page).click();
  await expect(tableBody(page).getByText("Loading…", { exact: true })).toBeVisible();
  await expect(toast(page)).toContainText(WAITING);
  await stop(page).click();
  await expect(toast(page)).toHaveText("Cancelled while reconnecting [DEV] shop_app through SSH.×");
  await expect(tableBody(page).getByText("Loading…", { exact: true })).toHaveCount(0);
  // Once the source answers, Reload loads the primary key and the rows
  await reconnect(page, null);
  await reload(page).click();
  await expect(page.locator(".statusbar")).toContainText(/rows retrieved/);
  await expect(toast(page)).toHaveCount(0);
});

test("a load that fails for its own reason after its source reconnected says that reason, not that it couldn't reconnect", async ({ page }) => {
  await reconnect(page, { fail: "permission denied for schema public", own: true, after: 1800 });
  await users(page).dblclick();
  await expect(toast(page)).toContainText(WAITING);
  // The rows still load, read-only, and the status bar says why
  await expect(page.locator(".statusbar")).toContainText("Read-only: couldn't read the columns of public.users: permission denied for schema public");
  await expect(toast(page)).toHaveCount(0);
});

test("the waiting toast goes once the backend no longer lists the source", async ({ page }) => {
  // Listed for 3 s: the toast (shown after a second) has two seconds to be seen even on a slow browser, then goes
  await reconnect(page, { listFor: 3000 });
  await users(page).dblclick();
  await expect(toast(page)).toContainText(WAITING);
  await expect(running(page)).toContainText(WAITING);
  await expect(toast(page)).toHaveCount(0, { timeout: 8000 });
  await expect(running(page)).not.toContainText("Reconnecting");
});
