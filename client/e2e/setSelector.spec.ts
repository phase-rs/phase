// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { expect, test } from "@playwright/test";

// The set picker lists every draftable set, so the pack order and the start button stay on screen while the grid
// scrolls under them. Only a real layout can show that: an `overflow: hidden` ancestor silently unsticks the bar.

const codes = Array.from({ length: 150 }, (_, i) => `s${i}`);
const pools = Object.fromEntries(codes.map((code, i) => [code, { name: `Set number ${i}` }]));
const scryfallSets = Object.fromEntries(
  codes.map((code, i) => [code, { name: `Set number ${i}`, released_at: `${2024 - Math.floor(i / 6)}-01-01` }]),
);

for (const viewport of [{ width: 1280, height: 800 }, { width: 390, height: 844 }]) {
  test(`the pack bar stays in view under a long set grid at ${viewport.width}x${viewport.height}`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await page.route(/\/draft-pools[^/]*\.json$/, (route) => route.fulfill({ json: pools }));
    await page.route(/\/scryfall-sets[^/]*\.json$/, (route) => route.fulfill({ json: scryfallSets }));
    await page.route(/\/set-list[^/]*\.json$/, (route) => route.fulfill({ json: {} }));
    await page.goto("/draft/quick");

    const start = page.getByRole("button", { name: "Start Draft" });
    const tile = page.getByRole("button", { name: "Add a pack of Set number 120", exact: true });
    await tile.scrollIntoViewIfNeeded();
    await expect(start).toBeInViewport();
    expect(await page.evaluate(() => window.scrollY)).toBeGreaterThan(viewport.height);

    // Adding a pack from far down the grid leaves the tile where it was, with the bar still on screen.
    await tile.evaluate((element) => element.scrollIntoView({ block: "center" }));
    const before = (await tile.boundingBox())!.y;
    await tile.click();
    await expect(page.getByRole("button", { name: "Fill the remaining 2 packs with Set number 120" })).toBeInViewport();
    await expect(start).toBeInViewport();
    await expect(start).toBeEnabled();
    expect(Math.abs((await tile.boundingBox())!.y - before)).toBeLessThan(2);
    await page.screenshot({ path: test.info().outputPath("stuck.png") });
  });
}
