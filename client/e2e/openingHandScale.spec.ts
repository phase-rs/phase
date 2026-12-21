/// <reference lib="dom" />
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test, type Locator, type Page, type TestInfo } from "@playwright/test";

// The real WASM engine exported this Momir match (Play first, before keeping or
// mulliganing). Momir supplies both decks, so the save only needs five basics.
const save = fileURLToPath(new URL("./fixtures/openingHandSave.zip", import.meta.url));
const database = Object.fromEntries(["Plains", "Island", "Swamp", "Mountain", "Forest"].map((subtype) => {
  const name = `Snow-Covered ${subtype}`;
  return [name.toLowerCase(), {
    name, mana_cost: { type: "NoCost" }, card_type: { supertypes: ["Basic", "Snow"], core_types: ["Land"], subtypes: [subtype] },
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  }];
}));

const face = ".modal-card-area :is([data-testid='card-art-fallback'], img)";
const viewports = [
  { width: 1920, height: 1080, scale: 1 },
  { width: 2560, height: 1440, scale: 4 / 3 },
  { width: 3840, height: 2160, scale: 2 },
  { width: 3840, height: 1200, scale: 1200 / 1080 },
  { width: 3840, height: 900, scale: 1 },
];

async function loadOpeningHand(page: Page) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  // Exercise the same face geometry even when card art is unavailable offline.
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: {
    language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, boardBackground: "none",
    masterVolume: 0, musicVolume: 0, sfxVolume: 0,
  } })));
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.setViewportSize(viewports[0]);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("button", { name: "From File", exact: true }).click();
  await page.locator("input[type=file]").setInputFiles(save);
  await page.mouse.move(0, 0);
}

interface OpeningHandLayout {
  fitsViewport: boolean;
  fullRow: boolean;
  hitTestable: boolean;
  dialogWidth: number;
  dialogHeight: number;
  faceWidth: number;
  faceHeight: number;
  overlap: number;
  titleHeight: number;
  actionHeight: number;
}

function measure(dialog: Locator, action: string): Promise<OpeningHandLayout> {
  return dialog.evaluate((panel, { face, action }) => {
    const titleText = document.createRange();
    titleText.selectNodeContents(panel.querySelector("h2")!);
    const panelBox = panel.getBoundingClientRect();
    const actionBox = Array.from(panel.querySelectorAll("button")).find((button) => button.textContent?.trim() === action)!.getBoundingClientRect();
    const peekBox = panel.querySelector("button[aria-label='Move dialog out of the way']")!.getBoundingClientRect();
    const faces = Array.from(panel.querySelectorAll(face));
    const boxes = faces.map((card) => card.getBoundingClientRect());
    const strip = panel.querySelector(".modal-card-area")!.getBoundingClientRect();
    const insideViewport = (box: DOMRect) => box.width > 0 && box.height > 0 &&
      box.left >= 0 && box.top >= 0 && box.right <= window.innerWidth && box.bottom <= window.innerHeight;
    return {
      fitsViewport: [panelBox, actionBox, peekBox, ...boxes].every(insideViewport),
      fullRow: boxes.every((box) => box.left >= strip.left && box.right <= strip.right),
      hitTestable: boxes.every((box, i) => faces[i].contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))),
      dialogWidth: panelBox.width,
      dialogHeight: panelBox.height,
      faceWidth: boxes[0].width,
      faceHeight: boxes[0].height,
      overlap: boxes[0].right - boxes[1].left,
      titleHeight: titleText.getBoundingClientRect().height,
      actionHeight: actionBox.height,
    };
  }, { face, action });
}

async function checkLayouts(page: Page, dialog: Locator, action: string, stage: "review" | "bottom", info: TestInfo) {
  await expect(dialog.getByRole("button", { name: action, exact: true })).toBeVisible();
  const cards = dialog.locator("[data-card-hover]");
  await expect(cards).toHaveCount(7);
  await expect(dialog.locator(face)).toHaveCount(7);
  // The footer can appear before the bottoming cards finish their deal.
  await expect.poll(() => cards.evaluateAll((nodes) => nodes.every((node) => {
    const style = getComputedStyle(node);
    return style.transform === "none" && style.opacity === "1";
  }))).toBe(true);

  let baseline: OpeningHandLayout | undefined;
  for (const { width, height, scale } of viewports) {
    await page.setViewportSize({ width, height });
    await expect.poll(() => page.evaluate(() => Number(document.documentElement.style.getPropertyValue("--screen-scale")))).toBeCloseTo(scale, 5);
    const layout = await measure(dialog, action);
    const label = `${stage}-${width}x${height}`;
    await info.attach(label, { body: JSON.stringify(layout), contentType: "application/json" });
    if (process.env.OPENING_HAND_SCALE_FRAMES && (height === 1440 || height === 2160)) {
      await page.screenshot({ path: join(process.env.OPENING_HAND_SCALE_FRAMES, `${label}.png`) });
    }
    // mcheck reads a custom assertion message as an error, so the case is named in the values.
    expect.soft({ label, ...layout }).toMatchObject({ label, fitsViewport: true, fullRow: true, hitTestable: true });
    if (!baseline) {
      baseline = layout;
      expect(layout).toMatchObject({ faceWidth: 257, faceHeight: 360 });
      expect(layout.overlap).toBe(stage === "review" ? 26 : 18);
      continue;
    }
    if (scale === 1) {
      // Chromium can report 47.99994px for the same 48px action after
      // resizing. Keep the rest of the unscaled geometry exact.
      expect({ label, ...layout }).toEqual({
        label, ...baseline, actionHeight: expect.closeTo(baseline.actionHeight, 3),
      });
      continue;
    }
    // Fractional zoom snaps borders and font metrics to physical pixels.
    const keys = ["dialogWidth", "dialogHeight", "faceWidth", "faceHeight", "overlap", "titleHeight", "actionHeight"] as const;
    const unscaled = keys.filter((key) => Math.abs(layout[key] - baseline![key] * scale) >= 4);
    expect.soft({ label, unscaled }).toEqual({ label, unscaled: [] });
  }
}

test("the opening-hand review and bottom selection scale with the viewport without clipping the overlapped row", async ({ page }, info) => {
  await loadOpeningHand(page);
  const review = page.getByRole("dialog", { name: "Review your opening hand", exact: true });
  await checkLayouts(page, review, "Keep Hand", "review", info);

  await page.setViewportSize({ width: 3840, height: 2160 });
  await review.getByRole("button", { name: "Move dialog out of the way" }).click();
  await page.getByRole("button", { name: "Restore dialog" }).click();
  const preview = page.locator("[data-card-preview]");
  await review.locator(face).first().hover();
  await expect(preview).toBeVisible();
  await review.getByRole("button", { name: "Mulligan to 6", exact: true }).click();
  await expect(review.getByText("Mulligan 1 · London", { exact: true })).toBeVisible();
  await review.getByRole("button", { name: "Keep Hand", exact: true }).click();
  await page.mouse.move(0, 0);

  const bottom = page.getByRole("dialog", { name: "Put 1 card on the bottom", exact: true });
  await checkLayouts(page, bottom, "Confirm Selection", "bottom", info);
  await page.setViewportSize({ width: 3840, height: 2160 });
  const confirm = bottom.getByRole("button", { name: "Confirm Selection", exact: true });
  await expect(confirm).toBeDisabled();
  await bottom.locator("button[data-card-hover]").last().click();
  await expect(bottom.getByText("Selected 1 of 1", { exact: true })).toBeVisible();
  await confirm.click();
  await expect(bottom).toBeHidden();
});
