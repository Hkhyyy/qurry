import { dialog, expect, openApp, test, treeNode } from "./app";

// Full-text Search (#272): a table whose statement timed out or failed is named under the results, never read as "no match"

async function search(page: import("@playwright/test").Page, text: string) {
  await treeNode(page, "[DEV] shop_app").click();
  await page.keyboard.press("Meta+Alt+Shift+KeyF");
  await dialog(page).getByRole("textbox").first().fill(text);
  await page.keyboard.press("Enter");
}

test("a table that timed out and one that failed are listed; the other tables' matches still show", async ({ page }) => {
  await openApp(page);
  await page.evaluate(() => ((window as any).__mockFtsLeftOut = true));
  await search(page, "kim");
  const find = page.locator(".find-panel");
  await expect(find.locator(".find-table", { hasText: "public.users" })).toBeVisible();
  await expect(find.locator(".find-summary")).toHaveText("3 matches in 1 tables");
  const line = find.getByRole("button", { name: "2 tables not searched: 1 timed out, 1 failed" });
  await expect(line).toHaveAttribute("aria-expanded", "false");
  await expect(page.locator(".statusbar")).toContainText("2 tables not searched");
  // Opens with the keyboard into the tables and why
  await line.focus();
  await page.keyboard.press("Enter");
  await expect(line).toHaveAttribute("aria-expanded", "true");
  const rows = find.locator(".find-left-out-list li");
  await expect(rows).toHaveCount(2);
  await expect(rows.nth(0)).toContainText("public.payments");
  await expect(rows.nth(0)).toContainText("Timed out");
  await expect(rows.nth(1)).toContainText("public.audit_log");
  await expect(rows.nth(1)).toContainText("permission denied for table audit_log");
  // What it means, once, behind the ⓘ
  await find.getByRole("button", { name: "About tables not searched" }).click();
  await expect(page.getByText("may still hold matches")).toBeVisible();
});

test("every table searched: no line", async ({ page }) => {
  await openApp(page);
  await search(page, "kim");
  const find = page.locator(".find-panel");
  await expect(find.locator(".find-summary")).toHaveText("3 matches in 1 tables");
  await expect(find.locator(".find-left-out")).toHaveCount(0);
});
