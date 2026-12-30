// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { expect, test } from "@playwright/test";
import type { Locator, Page } from "@playwright/test";

// The set picker lists every draftable set, so the pack order and the start button stay on screen while the grid
// scrolls under them. Only a real layout can show that: an `overflow: hidden` ancestor silently unsticks the bar.

const codes = Array.from({ length: 150 }, (_, i) => `s${i}`);
const pools = Object.fromEntries(
  codes.map((code, i) => [code, { name: `Set number ${i}`, release_date: `${2024 - Math.floor(i / 6)}-01-01` }]),
);

async function openPicker(page: Page, path: string) {
  await page.route(/\/draft-pools[^/]*\.json$/, (route) => route.fulfill({ json: pools }));
  await page.route(/\/scryfall-sets[^/]*\.json$/, (route) => route.fulfill({ json: {} }));
  await page.route(/\/set-list[^/]*\.json$/, (route) => route.fulfill({ json: {} }));
  await page.goto(path);
}

const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });
/** A tile far enough down that every row above it can move it. */
const deepTile = (page: Page) => button(page, "Add a pack of Set number 120");

async function center(tile: Locator) {
  await tile.evaluate((element) => element.scrollIntoView({ block: "center" }));
}

/** Runs a pack edit and checks that the tile stays where it was on screen. */
async function expectStill(tile: Locator, edit: () => Promise<void>) {
  const before = (await tile.boundingBox())!.y;
  await edit();
  expect(Math.abs((await tile.boundingBox())!.y - before)).toBeLessThan(2);
  await expect(tile).toBeInViewport();
}

for (const viewport of [{ width: 1280, height: 800 }, { width: 390, height: 844 }]) {
  test.describe(`at ${viewport.width}x${viewport.height}`, () => {
    test.use({ viewport });

    test("the pack bar stays in view under a long set grid", async ({ page }) => {
      await openPicker(page, "/draft/quick");
      const start = button(page, "Start Draft");
      const tile = deepTile(page);
      await tile.scrollIntoViewIfNeeded();
      await expect(start).toBeInViewport();
      expect(await page.evaluate(() => window.scrollY)).toBeGreaterThan(viewport.height);

      await center(tile);
      await expectStill(tile, async () => {
        await tile.click();
        await expect(button(page, "Fill the remaining 2 packs with Set number 120")).toBeInViewport();
      });
      await expect(start).toBeInViewport();
      await expect(start).toBeEnabled();
      await page.screenshot({ path: test.info().outputPath("stuck.png") });
    });

    test("the chosen tile stays in view when the tile shortcuts become unavailable", async ({ page }) => {
      await openPicker(page, "/draft/quick");
      const tile = deepTile(page);
      const fill = (count: number) => button(page, `Fill ${count} open packs with Set number 120`);
      await center(tile);

      // Picks one by one, down to a single open pack.
      await tile.click();
      await expect(fill(2)).toBeVisible();
      await expectStill(tile, async () => {
        await tile.click();
        await expect(page.getByRole("button", { name: /open packs? with/ })).toHaveCount(0);
      });

      // The shortcut, straight to a full list.
      await button(page, "Clear").click();
      await center(tile);
      await expectStill(tile, async () => {
        await fill(3).click();
        await expect(button(page, "Remove pack 3")).toBeAttached();
      });
      await expect(button(page, "Start Draft")).toBeInViewport();
    });

    test("the pod setup keeps Create Pod in view under a long set grid", async ({ page }) => {
      await openPicker(page, "/draft-pod");
      await page.getByRole("button", { name: /^Host a Pod/ }).click();
      const tile = deepTile(page);
      await tile.scrollIntoViewIfNeeded();
      expect(await page.evaluate(() => window.scrollY)).toBeGreaterThan(viewport.height);
      await expect(button(page, "Create Pod")).toBeInViewport();
    });
  });
}

test("a window too short for a stuck bar lets it scroll away", async ({ page }) => {
  await page.setViewportSize({ width: 844, height: 390 });
  await openPicker(page, "/draft/quick");
  const tile = deepTile(page);
  await center(tile);
  await tile.click();

  // The bar is above the fold here, and a pack edit still leaves the grid still.
  await expectStill(tile, async () => {
    await tile.click();
    await expect(button(page, "Remove pack 2")).toBeAttached();
  });
  await expect(button(page, "Start Draft")).not.toBeInViewport();
  await expect(button(page, "Remove pack 1")).not.toBeInViewport();
});

test("every control in the picker is at least 44 by 44", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await openPicker(page, "/draft/quick");
  await center(deepTile(page));
  // One chosen pack brings up every control: reorder, remove, clear, both fills.
  await deepTile(page).click();
  await expect(button(page, "Fill the remaining 2 packs with Set number 120")).toBeVisible();

  // The picker's own controls; its first block is the shared bot difficulty selector.
  const tooSmall = () =>
    page.getByRole("searchbox").evaluate((search) =>
      Array.from(search.closest("div.gap-6")!.querySelectorAll(":scope > :not(:first-child) :is(button, input)"))
        .map((control) => ({ control, box: control.getBoundingClientRect() }))
        .filter(({ box }) => box.width < 44 || box.height < 44)
        .map(({ control, box }) => `${control.getAttribute("aria-label") ?? control.textContent}: ${box.width}x${box.height}`),
    );
  expect(await tooSmall()).toEqual([]);

  // A full list hides the tile shortcuts, which keep their size.
  await button(page, "Fill the remaining 2 packs with Set number 120").click();
  await expect(button(page, "Remove pack 3")).toBeVisible();
  expect(await tooSmall()).toEqual([]);
  await page.screenshot({ path: test.info().outputPath("targets.png") });
});

test("a pack edit after the window is resized leaves the grid still", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await openPicker(page, "/draft/quick?mode=sealed");
  const tile = deepTile(page);
  await center(tile);
  await button(page, "Fill 6 open packs with Set number 120").click();
  const list = page.getByRole("list").filter({ has: button(page, "Remove pack 1") });
  const listHeight = async () => (await list.boundingBox())!.height;
  const tall = await listHeight();

  // The shorter window caps the pack list lower, and five packs still reach that cap.
  await page.setViewportSize({ width: 390, height: 650 });
  await expect.poll(listHeight).toBeLessThan(tall - 20);
  await center(tile);
  const capped = await listHeight();
  await expectStill(tile, async () => {
    await button(page, "Remove pack 1").click();
    await expect(button(page, "Remove pack 6")).toHaveCount(0);
  });
  expect(await listHeight()).toBe(capped);
});
