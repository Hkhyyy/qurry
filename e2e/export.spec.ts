import type { Page } from "@playwright/test";
import { dialog, expect, openApp, openConsole, runAll, test, treeItem, typeSql, work } from "./app";

// Export Data (#241): the format list keeps each format's settings, Excel goes to a file only, the leading-zeros hint switches to
// Excel, the file is written with the options, a grid's loaded rows and selection go without running again, a file that is there
// is replaced only when confirmed
test.beforeEach(async ({ page }) => openApp(page));

const exported = (page: Page) => page.evaluate(() => (window as any).__mockExported?.at(-1));
const format = (page: Page, name: RegExp) => dialog(page).getByRole("radiogroup", { name: "Format" }).getByRole("radio", { name });
const zeros = (page: Page) => dialog(page).getByRole("checkbox", { name: "Keep leading zeros for Excel" });
const file = (page: Page) => dialog(page).getByRole("textbox", { name: "File" });

async function openExport(page: Page) {
  await treeItem(page, "users").first().dblclick();
  await expect(work(page).getByRole("gridcell", { name: "user_1", exact: true })).toBeVisible();
  await work(page).getByRole("button", { name: "Export Data…" }).click();
  await expect(dialog(page).locator(".ui-modal-title")).toHaveText("Export users");
}

test("switching the format keeps each format's settings and the file's extension follows", async ({ page }) => {
  await openExport(page);
  await zeros(page).check();
  await dialog(page).getByRole("combobox").nth(2).selectOption("crlf");
  await format(page, /^JSON/).check();
  await expect(file(page)).toHaveValue("~/Downloads/users.json");
  // One object per line by default (as JSON was written before the options), pretty on request
  await expect(dialog(page).getByRole("checkbox", { name: "Pretty print" })).not.toBeChecked();
  await expect(dialog(page).locator(".export-preview")).toContainText('"user_name":"user_1"');
  await format(page, /^CSV/).check();
  await expect(zeros(page)).toBeChecked();
  await expect(dialog(page).getByRole("combobox").nth(2)).toHaveValue("crlf");
  await expect(file(page)).toHaveValue("~/Downloads/users.csv");
});

test("Excel goes to a file: Clipboard is off and disabled, the sheet previews typed cells", async ({ page }) => {
  await openExport(page);
  const clip = dialog(page).getByRole("radio", { name: "Clipboard" });
  await clip.check();
  await expect(dialog(page).getByRole("button", { name: "Copy" })).toBeVisible();
  await format(page, /^Excel/).check();
  await expect(clip).toBeDisabled();
  await expect(dialog(page).getByRole("radio", { name: "File", exact: true })).toBeChecked();
  await expect(dialog(page).getByRole("button", { name: "Export", exact: true })).toBeVisible();
  await expect(dialog(page).locator(".export-sheet")).toContainText("user_1");
});

test("the leading-zeros hint's link switches to Excel", async ({ page }) => {
  await openExport(page);
  await dialog(page).getByRole("button", { name: "export Excel (.xlsx)" }).click();
  await expect(format(page, /^Excel/)).toBeChecked();
  await expect(file(page)).toHaveValue("~/Downloads/users.xlsx");
});

test("Export writes the file with the options, all rows by running the query again, and remembers the choices", async ({ page }) => {
  await openExport(page);
  await zeros(page).check();
  await dialog(page).getByRole("button", { name: "Export", exact: true }).click();
  await expect(dialog(page)).toHaveCount(0);
  const a = await exported(page);
  expect(a.format).toBe("csv");
  expect(a.path).toBe("~/Downloads/users.csv");
  expect(a.options.leadingZeros).toBe(true);
  expect(a.rows).toBeNull();
  expect(a.open).toBe(true);
  expect(a.sql).toMatch(/^select \* from/i);
  await expect(page.locator(".statusbar")).toContainText("Exported 500 rows to ~/Downloads/users.csv", { timeout: 10_000 });
  // Opened again: the same format and its settings
  await work(page).getByRole("button", { name: "Export Data…" }).click();
  await expect(format(page, /^CSV/)).toBeChecked();
  await expect(zeros(page)).toBeChecked();
});

test("loaded rows and a selection go as the grid holds them, without running again", async ({ page }) => {
  await openExport(page);
  await dialog(page).getByRole("radio", { name: /^Loaded · 500/ }).check();
  await dialog(page).getByRole("radio", { name: "Clipboard" }).check();
  await dialog(page).getByRole("button", { name: "Copy" }).click();
  await expect.poll(async () => (await exported(page))?.rows?.rows.length).toBe(500);
  // Two cells of user_name, rows 1–2
  await page.keyboard.press("Escape");
  await work(page).getByRole("gridcell", { name: "user_1", exact: true }).click();
  await work(page).getByRole("gridcell", { name: "user_2", exact: true }).click({ modifiers: ["Shift"] });
  await work(page).getByRole("button", { name: "Export Data…" }).click();
  const sel = dialog(page).getByRole("radio", { name: "Selection · 2 × 1" });
  await sel.check();
  await expect(dialog(page).locator(".export-preview")).toHaveText(/^user_name\s+user_1\s+user_2\s*$/);
  await dialog(page).getByRole("button", { name: "Copy" }).click();
  await expect.poll(async () => (await exported(page))?.rows).toEqual({ columns: [{ name: "user_name", typeName: "VARCHAR" }], rows: [["user_1"], ["user_2"]], cut: [] });
});

test("a file that is there is replaced only when confirmed; Choose… picks without asking again", async ({ page }) => {
  await openExport(page);
  await file(page).fill("~/Downloads/exists.csv");
  await dialog(page).getByRole("button", { name: "Export", exact: true }).click();
  const ask = page.locator(".ui-modal[aria-modal]", { hasText: "exists.csv already exists" });
  await expect(ask).toBeVisible();
  await ask.getByRole("button", { name: "Cancel" }).click();
  await expect(file(page)).toHaveValue("~/Downloads/exists.csv");
  await dialog(page).getByRole("button", { name: "Choose…" }).click();
  await expect(file(page)).toHaveValue("~/Documents/exists.csv");
  await dialog(page).getByRole("button", { name: "Export", exact: true }).click();
  await expect(dialog(page)).toHaveCount(0);
  expect((await exported(page)).path).toBe("~/Documents/exists.csv");
});

test("a path the export refuses stays in the dialog with why; a failure after it closed says why in the status bar", async ({ page }) => {
  await openExport(page);
  await file(page).fill("report.csv");
  await dialog(page).getByRole("button", { name: "Export", exact: true }).click();
  await expect(dialog(page)).toContainText("Type a full path or ~/…");
  // Changing the path answers it
  await file(page).fill("~/denied/users.csv");
  await expect(dialog(page)).not.toContainText("Type a full path or ~/…");
  await dialog(page).getByRole("button", { name: "Export", exact: true }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.locator(".statusbar")).toContainText("Permission denied");
});

test("a value cut in the grid leaves Loaded off and All rows picked; a selection without one still goes (#243)", async ({ page }) => {
  await openConsole(page);
  await typeSql(page, "select * from cut_demo");
  await runAll(page);
  await expect(work(page).locator(".cell.cut").first()).toBeVisible();
  // Rows 5–6 of id: no cut value there
  await work(page).getByRole("gridcell", { name: "5", exact: true }).first().click();
  await work(page).getByRole("gridcell", { name: "6", exact: true }).first().click({ modifiers: ["Shift"] });
  await work(page).getByTitle(/^Export Data…/).click();
  await expect(dialog(page).getByRole("radio", { name: "All rows" })).toBeChecked();
  await expect(dialog(page).getByRole("radio", { name: /^Loaded/ })).toBeDisabled();
  const sel = dialog(page).getByRole("radio", { name: /^Selection/ });
  await expect(sel).toBeEnabled();
  await dialog(page).getByRole("button", { name: "About Rows" }).click();
  await expect(page.getByText(/Some values are cut in the grid/)).toBeVisible();
  await page.keyboard.press("Escape");
  await sel.check();
  await dialog(page).getByRole("radio", { name: "Clipboard" }).check();
  await dialog(page).getByRole("button", { name: "Copy" }).click();
  await expect.poll(async () => (await exported(page))?.rows?.rows).toEqual([[5], [6]]);
});
