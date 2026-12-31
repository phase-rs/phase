/// <reference lib="dom" />
import { expect, test, type Page, type Route } from "@playwright/test";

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

async function openStyles(page: Page): Promise<(style: string) => Promise<void>> {
  await page.getByRole("button", { name: "Settings", exact: true }).first().click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Visual", exact: true }).click();
  return (style) => settings.locator(`[data-style-option="${style}"]`).click();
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
    await (await openStyles(page))("versus");
    await expect.poll(() => failed).toBeGreaterThan(0);
    // Long enough for a reload to have started.
    await page.waitForTimeout(1000);
    expect(await sameDocument(page)).toBe(true);
    expect(await reloadsCounted(page)).toBe(0);
    await expect(page.getByRole("dialog", { name: "Settings", exact: true })).toBeVisible();
    expect(await page.locator("html").getAttribute("data-ui-style")).toBe(styled ? "versus" : null);
  });
}

// A stylesheet asked for a second time while it is still on its way must be waited for
// again, or the newest choice is judged without it and never applies.
for (const [what, slow, choices] of [
  ["shared stylesheet is slow", "ui-style-shared", ["versus", "empress"]],
  ["style's own stylesheet is slow", "versus", ["versus", "classic", "versus"]],
] as const) {
  test(`the newest of several quick choices applies when the ${what}`, async ({ page }) => {
    const held: Route[] = [];
    const arrived: string[] = [];
    page.on("requestfinished", (request) => { arrived.push(request.url()); });
    await page.route(`**/assets/ui-style/${slow}-*.css`, (route) => { held.push(route); });
    await openApp(page);
    const choose = await openStyles(page);
    for (const style of choices) await choose(style);
    const newest = choices[choices.length - 1];
    await expect.poll(() => held.length).toBe(1);
    const others = slow === "versus" ? ["ui-style-shared"] : ["versus", "empress"];
    await expect.poll(() => others.every((name) => arrived.some((url) => url.includes(`/ui-style/${name}-`) && url.endsWith(".css")))).toBe(true);
    // Long enough for a choice that did not wait to have given up.
    await page.waitForTimeout(500);
    expect(await page.locator("html").getAttribute("data-ui-style")).toBeNull();
    await held[0].continue();
    await expect(page.locator("html")).toHaveAttribute("data-ui-style", newest);
    expect(await sameDocument(page)).toBe(true);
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
