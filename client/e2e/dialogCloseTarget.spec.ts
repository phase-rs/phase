/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import { expectReach44 } from "./hitTargetReach";

// The shared dialog's close button is a 32px control with an invisible 44px hit area on a
// coarse-primary tablet (`touch-tablet`: 700px+ wide and tall). Real WASM adapter, real
// layout, real pointer hit testing: the button must still be drawn at 32x32, a tap in each
// added band must close the dialog, and a tap just past the bands must not.
const checkpoint = readFileSync(new URL("./auraCopyChoiceControl.state.json", import.meta.url), "utf8");
const database: unknown = JSON.parse(readFileSync(new URL("./auraCopyChoiceControl.cards.json", import.meta.url), "utf8"));

const DIALOG = { name: "You", exact: true } as const;

async function loadBoard(page: Page): Promise<void> {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0,
        masterVolume: 0, sfxVolume: 0, musicVolume: 0,
        priorityPassingMode: "Standard", cardPreviewMode: "side", boardBackground: "none",
      },
    }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(checkpoint);
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByText("Choose a permanent to copy", { exact: true })).toBeVisible();
}

/** Open the Aura dialog from the HUD badge and return its close button once it has settled. */
async function openDialog(page: Page): Promise<Locator> {
  await page.getByRole("button", { name: "1 enchantment on this player", exact: true }).click();
  const dialog = page.getByRole("dialog", DIALOG);
  await expect(dialog).toBeVisible();
  const close = dialog.getByRole("button", { name: "Close", exact: true });
  await expect(close).toBeVisible();
  // Wait for the entrance to finish so the box is the resting one.
  await expect.poll(async () => {
    const a = await close.boundingBox();
    await page.waitForTimeout(100);
    const b = await close.boundingBox();
    return !!a && !!b && a.x === b.x && a.y === b.y && a.width === b.width;
  }).toBe(true);
  return close;
}

async function expectDrawnAt32(close: Locator): Promise<{ x: number; y: number }> {
  const box = (await close.boundingBox())!;
  expect(box.width).toBeCloseTo(32, 1);
  expect(box.height).toBeCloseTo(32, 1);
  return box;
}

// Offsets from the button's top-left corner, one point in the middle of each added band
// (4px left, 8px above, 8px right, 4px below the 32px button), away from the rounded corner.
const BANDS = [
  { name: "left", dx: -2, dy: 16 },
  { name: "below", dx: 16, dy: 34 },
  { name: "right", dx: 36, dy: 16 },
  { name: "above", dx: 16, dy: -4 },
];
// Points just past the bands, over the header: nothing there may close the dialog.
const BEYOND = [
  { name: "left", dx: -8, dy: 16 },
  { name: "below", dx: 16, dy: 40 },
];

for (const viewport of [
  { width: 744, height: 1133 },
  { width: 820, height: 1180 },
  { width: 1366, height: 1024 },
]) {
  test.describe(`close button on a coarse tablet ${viewport.width}x${viewport.height}`, () => {
    test.use({ viewport, hasTouch: true });

    test("is drawn at 32x32, reaches 44px, and closes from a tap in every added band", async ({ page }) => {
      await loadBoard(page);
      expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(true);

      let close = await openDialog(page);
      await expectDrawnAt32(close);
      await expectReach44(close);

      for (const [index, band] of BANDS.entries()) {
        // The first round reuses the dialog opened above; later rounds reopen it.
        if (index > 0) close = await openDialog(page);
        const box = await expectDrawnAt32(close);
        await page.touchscreen.tap(box.x + band.dx, box.y + band.dy);
        await expect(page.getByRole("dialog", DIALOG), `a tap in the ${band.name} band closes the dialog`).toBeHidden();
        // Wait for the badge to be usable again before the next round.
        await expect(page.getByRole("button", { name: "1 enchantment on this player", exact: true })).toBeVisible();
      }
    });

    test("does not close from a tap just past the added bands", async ({ page }) => {
      await loadBoard(page);
      for (const spot of BEYOND) {
        const close = await openDialog(page);
        const box = await expectDrawnAt32(close);
        await page.touchscreen.tap(box.x + spot.dx, box.y + spot.dy);
        await page.waitForTimeout(300);
        await expect(page.getByRole("dialog", DIALOG), `a tap past the ${spot.name} band leaves the dialog open`).toBeVisible();
        await close.click();
        await expect(page.getByRole("dialog", DIALOG)).toBeHidden();
      }
    });
  });
}

test.describe("close button with a mouse on a 1920x1080 desktop", () => {
  test.use({ viewport: { width: 1920, height: 1080 }, hasTouch: false });

  test("is drawn at 32x32 and does not close from a click beside it", async ({ page }) => {
    await loadBoard(page);
    expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(false);
    const close = await openDialog(page);
    const box = await expectDrawnAt32(close);
    for (const band of BANDS.slice(0, 2)) {
      await page.mouse.click(box.x + band.dx, box.y + band.dy);
      await page.waitForTimeout(300);
      await expect(page.getByRole("dialog", DIALOG), `a click in the ${band.name} strip is not a close on a mouse`).toBeVisible();
    }
  });
});
