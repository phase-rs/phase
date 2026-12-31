/// <reference lib="dom" />
import { expect, test, type Page } from "@playwright/test";

// The interface styles are optional files of the production build. One that can't be
// downloaded must leave the running app as it was; a required file keeps its recovery,
// a reload.
declare global { interface Window { sameDocument?: boolean } }

async function openApp(page: Page): Promise<void> {
  for (const file of ["card-data", "scryfall-data", "scryfall-sets"]) {
    await page.route(`**/${file}.json`, (route) => route.fulfill({ json: {} }));
  }
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Settings", exact: true }).first()).toBeVisible();
  await page.evaluate(() => { window.sameDocument = true; });
}

async function chooseVersus(page: Page): Promise<void> {
  await page.getByRole("button", { name: "Settings", exact: true }).first().click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Visual", exact: true }).click();
  await settings.getByRole("radio", { name: /Versus/ }).click();
}

const sameDocument = (page: Page) => page.evaluate(() => window.sameDocument === true);
const reloadsCounted = (page: Page) => page.evaluate(() =>
  Object.keys(sessionStorage).filter((key) => key.startsWith("chunk-reload:")).length);

for (const [what, pattern, styled] of [
  ["any of a style's files", "**/assets/ui-style/**", false],
  ["a style's stylesheets", "**/assets/ui-style/*.css", false],
  ["a style's own layer", "**/assets/ui-style/UiStyleLayer*", true],
] as const) {
  test(`failing to download ${what} leaves the app running`, async ({ page }) => {
    let failed = 0;
    await page.route(pattern, (route) => { failed += 1; return route.abort(); });
    await openApp(page);
    await chooseVersus(page);
    await expect.poll(() => failed).toBeGreaterThan(0);
    // Long enough for a reload to have started.
    await page.waitForTimeout(1000);
    expect(await sameDocument(page)).toBe(true);
    expect(await reloadsCounted(page)).toBe(0);
    await expect(page.getByRole("dialog", { name: "Settings", exact: true })).toBeVisible();
    expect(await page.locator("html").getAttribute("data-ui-style")).toBe(styled ? "versus" : null);
  });
}

test("failing to download a required file still reloads the app", async ({ page }) => {
  await openApp(page);
  let failed = 0;
  await page.route("**/assets/MyDecksPage-*.js", (route) => {
    failed += 1;
    return failed === 1 ? route.abort() : route.continue();
  });
  await page.getByRole("link", { name: "Decks", exact: true }).or(page.getByRole("button", { name: "Decks", exact: true })).first().click();
  await expect.poll(() => sameDocument(page).catch(() => true)).toBe(false);
  expect(failed).toBeGreaterThan(0);
});
