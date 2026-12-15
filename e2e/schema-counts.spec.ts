import type { Page } from "@playwright/test";
import { dialog, editor, expect, menuItem, openApp, test, treeItem } from "./app";

// #281: every database the data source shows has its "n of m" schema count without being expanded: its schema list is read once
// on connect, and again only when it can have changed. [DEV] shop_app shows postgres and shop_app (its default, expanded on
// connect); shop_app_test is hidden
test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => ((window as any).__mockDevScope = { databases: ["postgres", "shop_app"] }));
  await openApp(page);
});

/** How many times the schema list of the [DEV] source's database was read */
const reads = (page: Page, db: string) => page.evaluate((t) => ((window as any).__mockSchemaReads ?? []).filter((x: string) => x === t).length as number, `dev::${db}`);
const dbRow = (page: Page, name: string) => page.locator(".ws-explorer.on").getByRole("treeitem", { name: new RegExp(`^${name}( \\d+ of \\d+)?$`) });

test("every shown database has its schema count without being expanded; a hidden one isn't read", async ({ page }) => {
  await expect(treeItem(page, "postgres 2 of 3")).toHaveAttribute("aria-expanded", "false");
  await expect(treeItem(page, "shop_app 2 of 3")).toHaveAttribute("aria-expanded", "true");
  await expect(dbRow(page, "shop_app_test")).toHaveCount(0);
  await expect.poll(() => reads(page, "postgres")).toBe(1);
  // The expanded default database shows the list read on connect: one read, not one for the badge and one for the tree
  expect(await reads(page, "shop_app")).toBe(1);
  expect(await reads(page, "shop_app_test")).toBe(0);
});

test("a database newly shown through Manage Shown Schemas is read then; the others aren't read again", async ({ page }) => {
  await expect(treeItem(page, "postgres 2 of 3")).toBeVisible();
  await page.locator(".ws-explorer.on .tree-node.conn .scope-badge").first().click();
  await page.locator(".scope-popup").getByRole("treeitem", { name: "shop_app_test", exact: true }).getByRole("checkbox").click();
  await page.keyboard.press("Enter");
  await expect(treeItem(page, "shop_app_test 2 of 3")).toHaveAttribute("aria-expanded", "false");
  expect(await reads(page, "shop_app_test")).toBe(1);
  expect(await reads(page, "postgres")).toBe(1);
});

test("Refresh on the data source reads every shown database's schemas again", async ({ page }) => {
  await expect(treeItem(page, "postgres 2 of 3")).toBeVisible();
  await treeItem(page, "[DEV] shop_app 2 of 3").click({ button: "right" });
  await menuItem(page, /^Refresh/).click();
  await expect.poll(() => reads(page, "postgres")).toBe(2);
  await expect.poll(() => reads(page, "shop_app")).toBe(2);
  await expect(treeItem(page, "postgres 2 of 3")).toBeVisible();
  expect(await reads(page, "shop_app_test")).toBe(0);
});

test("a schema created through New ▸ Schema… counts on its database at once, expanded or not", async ({ page }) => {
  await treeItem(page, "postgres 2 of 3").click({ button: "right" });
  await menuItem(page, "New ▸").hover();
  await menuItem(page, /^Schema…/).click();
  await dialog(page).getByRole("textbox").first().fill("audit");
  await dialog(page).getByRole("button", { name: "Create" }).click();
  await expect(treeItem(page, "postgres 3 of 4")).toHaveAttribute("aria-expanded", "false");
});

test("CREATE SCHEMA run in a console counts on that database", async ({ page }) => {
  await treeItem(page, "postgres 2 of 3").click({ button: "right" });
  await menuItem(page, "Navigation ▸").hover();
  await menuItem(page, /^Jump to Query Console…/).click();
  await menuItem(page, /^New Query Console/).click();
  await editor(page).click();
  await page.keyboard.type("create schema audit");
  await page.keyboard.press("Meta+Enter");
  await expect(treeItem(page, "postgres 3 of 4")).toHaveAttribute("aria-expanded", "false");
  // Only that database's list is read again
  expect(await reads(page, "shop_app")).toBe(1);
});

test("a database whose schemas can't be read shows no count; expanding it shows why", async ({ page }) => {
  await page.addInitScript(() => ((window as any).__mockDbRefuse = "postgres"));
  await page.reload();
  await expect(treeItem(page, "shop_app 2 of 3")).toBeVisible();
  await expect.poll(() => reads(page, "postgres")).toBe(1);
  await expect(treeItem(page, "postgres")).toHaveAttribute("aria-expanded", "false");
  await treeItem(page, "postgres").click();
  await page.keyboard.press("ArrowRight");
  await expect(page.locator(".ws-explorer.on .tree-status.err")).toContainText('permission denied for database "postgres"');
  expect(await reads(page, "postgres")).toBe(2);
});
