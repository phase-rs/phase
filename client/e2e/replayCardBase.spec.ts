/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// The replay page mounts the game board without the game page's
// `--screen-scale`, so the large-screen card sizes there come only from the
// shared CSS. At 3840x2160 `main` paints land and support cards from a
// `--card-base` of about 232px (and `--art-crop-base` of about 320px), twice
// the 1080p value; a replay must keep that size.
interface TargetSave { state: { format_config: unknown } }
const save = JSON.parse(readFileSync(new URL("./fixtures/gameChromeTargetSave.json", import.meta.url), "utf8")) as TargetSave;

// A recording with no moves and no decks: the board mounts on its starting state.
const replay = JSON.stringify({
  format_version: 8,
  header: {
    format_config: save.state.format_config,
    match_config: { match_type: "Bo1" },
    player_count: 2,
    first_player: 0,
    seed: 1,
    deck_data: null,
  },
  actions: [],
});

async function openReplay(page: Page, display: "full_card" | "art_crop") {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((display) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: { language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, boardBackground: "none", battlefieldCardDisplay: display },
    }));
  }, display);
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/replay");
  await page.locator("input[type='file']").setInputFiles({ name: "replay.json", mimeType: "application/json", buffer: Buffer.from(replay) });
  await expect(page.locator("[data-flex-zone='lands-col']").first()).toBeAttached({ timeout: 60_000 });
}

/** The painted width of `var(--card-base)` / `var(--art-crop-base)` and of the
 *  lands column's own card width, measured with a probe inside that column. */
const sizes = (page: Page) => page.evaluate(() => {
  const probe = (parent: Element, property: string) => {
    const element = document.createElement("div");
    element.style.cssText = `position:absolute;visibility:hidden;height:1px;width:var(${property})`;
    parent.appendChild(element);
    const width = element.getBoundingClientRect().width;
    element.remove();
    return width;
  };
  const lands = document.querySelector("[data-flex-zone='lands-col']")!;
  const support = document.querySelector("[data-flex-zone='support-col']")!;
  return {
    cardBase: probe(document.body, "--card-base"),
    artCropBase: probe(document.body, "--art-crop-base"),
    landCard: probe(lands, "--card-w"),
    landArtCrop: probe(lands, "--art-crop-w"),
    supportCard: probe(support, "--card-w"),
    supportArtCrop: probe(support, "--art-crop-w"),
  };
});

for (const display of ["full_card", "art_crop"] as const) {
  test(`replay at 3840x2160 keeps main's land and support card sizes: ${display}`, { tag: "@smoke" }, async ({ page }) => {
    await page.setViewportSize({ width: 1920, height: 1080 });
    await openReplay(page, display);
    const base = await sizes(page);
    await page.setViewportSize({ width: 3840, height: 2160 });
    await expect.poll(async () => (await sizes(page)).cardBase).toBeGreaterThan(base.cardBase * 1.95);
    const large = await sizes(page);
    // main: max(clamp(4.5rem, ..., 7.25rem), min(10.74vh, 6.04vw)) = 232px, and 320px for art crops.
    expect(large.cardBase).toBeCloseTo(232, 0);
    expect(large.artCropBase).toBeCloseTo(320, 0);
    // The lands column's cards follow: twice their 1080p size, as on main.
    expect(large.landCard / base.landCard).toBeGreaterThan(1.95);
    expect(large.landArtCrop / base.landArtCrop).toBeGreaterThan(1.95);
    expect(large.supportCard / base.supportCard).toBeGreaterThan(1.95);
    expect(large.supportArtCrop / base.supportArtCrop).toBeGreaterThan(1.95);
  });
}
