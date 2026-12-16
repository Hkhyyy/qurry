import type { Page } from "@playwright/test";
import { editor, expect, openApp, openConsole, runAll, test, typeSql } from "./app";

// #270: the core keeps each database's completion metadata for every console of both apps; the GUI tells it to read again on
// Refresh and after a schema change run here (forget_completion), and its next read waits for that (Tauri may run two calls in either order)

/** The completion calls from now on: [command, id] */
async function spy(page: Page) {
  await page.evaluate(() => {
    const w = window as any;
    const orig = w.__TAURI_INTERNALS__.invoke;
    w.__calls = [];
    w.__TAURI_INTERNALS__.invoke = (cmd: string, args: any) => {
      if (cmd === "forget_completion" || cmd === "completion_meta") w.__calls.push([cmd, args.id]);
      return orig(cmd, args);
    };
  });
  return () => page.evaluate(() => (window as any).__calls as [string, string][]);
}

test("consoles share one read; a schema change and Refresh forget it first, then it is read again", async ({ page }) => {
  await openApp(page);
  const calls = await spy(page);
  await openConsole(page);
  await expect.poll(calls).toEqual([["completion_meta", "dev"]]);
  await openConsole(page);
  await page.keyboard.type("select 1");
  await page.waitForTimeout(500);
  expect(await calls()).toEqual([["completion_meta", "dev"]]);

  await typeSql(page, "create table t270 (id int)");
  await runAll(page);
  await expect.poll(calls).toContainEqual(["forget_completion", "dev"]);
  await page.keyboard.type(" ");
  await expect.poll(async () => (await calls()).slice(1)).toEqual([["forget_completion", "dev"], ["completion_meta", "dev"]]);

  await page.locator(".ws-explorer.on .panel-header").getByRole("button", { name: /^Refresh/ }).click();
  await expect.poll(async () => (await calls()).slice(3)).toContainEqual(["forget_completion", "dev"]);
  await editor(page).click();
  await page.keyboard.type(" ");
  await expect.poll(async () => (await calls()).at(-1)).toEqual(["completion_meta", "dev"]);
});
