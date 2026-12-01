// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

import { gameObjectFactory } from "../src/test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../src/test/factories/gameStateFactory.ts";

// The saved-preference shapes this spec writes. Importing them from the store
// would pull the whole app graph into the Node project's type check.
type CardSizePreference = "small" | "medium" | "large";
type CappedTrack = { pct: number; pxCap: number };
type GridBands = { top: CappedTrack; bottom: CappedTrack };

// A layout fixture, not a rules scenario. Restore through the shipped Load Game
// State UI and real WASM adapter. Keep the native runtime defaults from the
// repository's serialized contract fixture; do not replace GamePage or GameBoard.
const envelope: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
if (!envelope || typeof envelope !== "object" || !("data" in envelope)
  || !envelope.data || typeof envelope.data !== "object" || !("state" in envelope.data)
  || !envelope.data.state || typeof envelope.data.state !== "object") {
  throw new Error("StateUpdate contract fixture has no state");
}
const nativeDefaults = envelope.data.state;
const forest = gameObjectFactory.land().named("Forest").params({
  card_id: 1, card_types: { supertypes: ["Basic"], subtypes: ["Forest"] },
});
const bear = gameObjectFactory.creature(2, 2).named("Grizzly Bears").onBattlefield().params({
  card_id: 2, mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
  color: ["Green"], base_color: ["Green"], card_types: { subtypes: ["Bear"] },
});
const needle = gameObjectFactory.artifact().named("Pithing Needle").onBattlefield().withCost([], 1).params({ card_id: 3 });
const battle = gameObjectFactory.named("Invasion of Kamigawa").onBattlefield().withCost(["Blue"], 3).colored("Blue").params({
  card_id: 4, card_types: { core_types: ["Battle"], subtypes: ["Siege"] }, counters: { Defense: 4 },
});
const libraries = [0, 1, 2, 3].map((seat) => Array.from({ length: 20 }, (_, index) =>
  forest.inLibrary().ownedBy(seat).withId(200 + seat * 20 + index).params({ card_id: 1 }).build()));
function boardState(seats: 2 | 4 = 4, withBattle = false) {
  const opponents = Array.from({ length: seats - 1 }, (_, index) => index + 1);
  return {
    ...nativeDefaults,
    ...gameStateFactory.withPlayers(...libraries.slice(0, seats).map((library, id) => ({
      id, library: library.map((object) => object.id), hand: id === 0 ? [1] : [],
    }))).withObjects(
      forest.inHand().ownedBy(0).withId(1).build(),
      ...Array.from({ length: seats }, (_, seat) => bear.ownedBy(seat).withId(101 + seat).params({ card_id: 2 }).build()),
      ...opponents.map((seat) => forest.onBattlefield().ownedBy(seat).withId(110 + seat).params({ card_id: 1 }).build()),
      ...opponents.map((seat) => needle.ownedBy(seat).withId(120 + seat).params({ card_id: 3 }).build()),
      ...(withBattle ? opponents.map((seat) => battle.ownedBy(seat).withId(130 + seat).params({ card_id: 4 }).build()) : []),
      ...libraries.slice(0, seats).flat(),
    ).priority(0).build(),
  };
}
const database = {
  forest: {
    name: "Forest", mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: "2", toughness: "2", loyalty: null, defense: null, oracle_text: null,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "pithing needle": {
    name: "Pithing Needle", mana_cost: { type: "Cost", generic: 1, shards: [] },
    card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "As this artifact enters, choose a card name.\nActivated abilities of sources with the chosen name can't be activated unless they're mana abilities.",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "invasion of kamigawa": {
    name: "Invasion of Kamigawa", mana_cost: { type: "Cost", generic: 3, shards: ["Blue"] },
    card_type: { supertypes: [], core_types: ["Battle"], subtypes: ["Siege"] },
    power: null, toughness: null, loyalty: null, defense: "4",
    oracle_text: "(As a Siege enters, choose an opponent to protect it. You and others can attack it. When it's defeated, exile it, then cast it transformed.)\nWhen this Siege enters, tap target artifact or creature an opponent controls and put a stun counter on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
};

async function loadBoard(page: Page, {
  layout = "focused", cardSize = "medium", seats = 4, bands, withBattle = false,
}: {
  layout?: "focused" | "split"; cardSize?: CardSizePreference; seats?: 2 | 4; bands?: GridBands; withBattle?: boolean;
} = {}) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ layout, cardSize, bands }) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", cardSize, multiplayerBoardLayout: layout,
        multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier: 0,
        battlefieldCardDisplay: "full_card",
        cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false,
        ...(bands ? { flexLayout: { gridBands: bands } } : {}),
      },
    }));
  }, { layout, cardSize, bands });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats, withBattle)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
}

async function changeCardSize(page: Page, cardSize: CardSizePreference) {
  await page.evaluate((cardSize) => {
    const value: unknown = JSON.parse(localStorage.getItem("phase-preferences") ?? "null");
    if (!value || typeof value !== "object" || !("state" in value)
      || !value.state || typeof value.state !== "object") throw new Error("No saved preferences");
    Object.assign(value.state, { cardSize });
    localStorage.setItem("phase-preferences", JSON.stringify(value));
  }, cardSize);
  await page.reload();
  await expect.poll(() => page.evaluate(() =>
    Number(document.documentElement.style.getPropertyValue("--card-size-scale")),
  )).toBe(cardSize === "small" ? 0.8 : cardSize === "large" ? 1.25 : 1);
}

for (const layout of ["focused", "split"] as const) {
  for (const cardSize of ["small", "medium", "large"] as const) {
    test(`${layout}, ${cardSize}: painted board scales on resize without changing saved bands`, async ({ page }) => {
      await page.setViewportSize({ width: 1920, height: 1080 });
      await loadBoard(page, { layout, cardSize, bands: { top: { pct: 8, pxCap: 60 }, bottom: { pct: 30, pxCap: 240 } } });
      const area = page.getByTestId("player-area-0");
      await expect(area).toBeVisible();
      const card = area.locator('[data-permanent-card="101"]');
      // Measure the painted CardImage face, not inline-wrapper baseline space.
      // Loading, image and art-fallback faces all consume the same dimensions.
      const creatureFace = card.locator('[class*="h-[var(--card-h)]"]').first();
      await expect(card).toBeVisible();
      const grid = area.locator('xpath=ancestor::*[contains(@style, "grid-template-rows")][1]');
      const readings = [];
      let referenceHandWidth = 0;
      let referencePreviewWidth = 0;
      for (const viewport of [
        { width: 1920, height: 1080 }, { width: 2560, height: 1440 },
        { width: 3840, height: 2160 }, { width: 844, height: 390 },
        { width: 390, height: 844 },
      ]) {
        await page.setViewportSize(viewport);
        const scale = Math.max(1, Math.min(viewport.width / 1920, viewport.height / 1080));
        await expect.poll(() => page.evaluate(() => Number(document.documentElement.style.getPropertyValue("--screen-scale")))).toBeCloseTo(scale);
        const compact = viewport.height < 500;
        await expect.poll(() => grid.evaluate((element, { layout, scale, compact }) => {
          const css = getComputedStyle(element);
          const height = element.getBoundingClientRect().height - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom);
          const rows = css.gridTemplateRows.split(" ").map(Number.parseFloat);
          return Math.max(
            Math.abs(rows[0] - (layout === "split" ? 0 : Math.min(height * 0.08, compact ? Infinity : 60 * scale))),
            Math.abs(rows[2] - Math.min(height * 0.3, compact ? Infinity : 240 * scale)),
          );
        }, { layout, scale, compact })).toBeLessThan(0.6);
        const bounds = await grid.evaluate((element) => {
          const css = getComputedStyle(element);
          const rect = element.getBoundingClientRect();
          return {
            height: rect.height - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom),
            rows: css.gridTemplateRows.split(" ").map(Number.parseFloat),
          };
        });
        expect(bounds.rows[0]).toBeCloseTo(layout === "split" ? 0 : Math.min(bounds.height * 0.08, compact ? Infinity : 60 * scale), 0);
        expect(bounds.rows[2]).toBeCloseTo(Math.min(bounds.height * 0.3, compact ? Infinity : 240 * scale), 0);
        if (viewport.width >= 1920) {
          // One creature, no own lands/support: the live lane has room to reach
          // the ceiling. A constant 150px ceiling fails at 1440p and 4K.
          await expect.poll(async () => (await creatureFace.boundingBox())?.height ?? 0).toBeCloseTo(150 * scale, 0);
        }
        const face = await creatureFace.boundingBox();
        expect(face).not.toBeNull();
        expect(face!.height).toBeGreaterThan(0);
        const hand = page.locator("[data-hand-card]").first();
        await expect(hand).toBeVisible();
        const handBox = await hand.boundingBox();
        expect(handBox).not.toBeNull();
        if (viewport.width === 1920) referenceHandWidth = handBox!.width;
        if (viewport.width === 2560) expect(handBox!.width).toBeGreaterThan(referenceHandWidth * 1.2);
        if (viewport.width === 3840) expect(handBox!.width).toBeGreaterThan(referenceHandWidth * 1.8);
        let previewBox = null;
        if (viewport.width >= 1920) {
          await card.hover();
          const preview = page.locator("[data-card-preview]");
          await expect(preview).toBeVisible();
          const image = preview.getByRole("img", { name: "Grizzly Bears", exact: true }).first();
          await expect(image).toBeVisible();
          previewBox = await image.boundingBox();
          expect(previewBox).not.toBeNull();
          if (viewport.width === 1920) referencePreviewWidth = previewBox!.width;
          if (viewport.width === 2560) expect(previewBox!.width).toBeGreaterThan(referencePreviewWidth * 1.2);
          if (viewport.width === 3840) expect(previewBox!.width).toBeGreaterThan(referencePreviewWidth * 1.8);
          expect(previewBox!.x).toBeGreaterThanOrEqual(0);
          expect(previewBox!.y).toBeGreaterThanOrEqual(0);
          expect(previewBox!.x + previewBox!.width).toBeLessThanOrEqual(viewport.width);
          expect(previewBox!.y + previewBox!.height).toBeLessThanOrEqual(viewport.height);
          if (viewport.width === 2560 || viewport.width === 3840) {
            await page.keyboard.down("Alt");
            const parsed = preview.locator("[data-card-hover]").filter({ hasText: "Engine Parse" });
            await expect(parsed).toBeVisible();
            await expect(image).not.toBeVisible();
            const parsedBox = await parsed.boundingBox();
            expect(parsedBox).not.toBeNull();
            expect(parsedBox!.width).toBeCloseTo(previewBox!.width, 0);
            await page.keyboard.up("Alt");
            // Alt is press-to-toggle; releasing it does not restore the art.
            await page.keyboard.press("Alt");
            await expect(image).toBeVisible();
          }
          await page.mouse.move(0, 0);
          await expect(preview).not.toBeVisible();
        }
        readings.push({ viewport, scale, rows: bounds.rows, creature: face, hand: handBox, preview: previewBox });
      }
      // Browser coverage is resize-only. Visibility without resize delivery is
      // discriminated by GamePage.screenScale.test.tsx, not by tab switching.
      await page.setViewportSize({ width: 3840, height: 2160 });
      await expect.poll(() => page.evaluate(() => document.documentElement.style.getPropertyValue("--screen-scale"))).toBe("2");
      await expect.poll(async () => grid.evaluate((element) => Number.parseFloat(getComputedStyle(element).gridTemplateRows.split(" ")[2]))).toBe(480);
      const saved = await page.evaluate(() => {
        const value: unknown = JSON.parse(localStorage.getItem("phase-preferences") ?? "null");
        if (!value || typeof value !== "object" || !("state" in value)
          || !value.state || typeof value.state !== "object" || !("flexLayout" in value.state)
          || !value.state.flexLayout || typeof value.state.flexLayout !== "object"
          || !("gridBands" in value.state.flexLayout)) throw new Error("No saved grid bands");
        return value.state.flexLayout.gridBands;
      });
      expect(saved).toEqual({ top: { pct: 8, pxCap: 60 }, bottom: { pct: 30, pxCap: 240 } });
      if (layout === "split") {
        await expect.poll(() => page.getByTestId("player-area-1").evaluate((element) =>
          Number(getComputedStyle(element).getPropertyValue("--card-size-scale")),
        )).toBe(0.62);
      }
      await page.getByRole("button", { name: "Game menu", exact: true }).click();
      await page.getByRole("button", { name: "Main Menu", exact: true }).click();
      await expect(area).not.toBeVisible();
      expect(await page.evaluate(() => document.documentElement.style.getPropertyValue("--screen-scale"))).toBe("");
      await test.info().attach("painted-bounds.json", { body: JSON.stringify(readings, null, 2), contentType: "application/json" });
    });
  }
}

for (const layout of ["focused", "split"] as const) {
  test(`${layout}: 4K bottom handle follows the live band while the default hand dock stays anchored`, async ({ page }) => {
    await page.setViewportSize({ width: 3840, height: 2160 });
    await loadBoard(page, { layout }); // No saved bands: exercise production defaults.
    const dock = page.locator('[data-flex-zone="player-row"]');
    const battlefield = page.locator('[data-flex-zone="battlefield"]');
    await expect.poll(async () => (await dock.boundingBox())?.height ?? 0).toBeCloseTo(300, 0);
    const dockBefore = (await dock.boundingBox())!;
    await expect.poll(async () => {
      const box = (await battlefield.boundingBox())!;
      return Math.abs(box.y + box.height - dockBefore.y);
    }).toBeLessThan(0.6);

    // The content-height row puts Grizzly Bears at the lane's top center,
    // where GamePage excludes [data-card-hover] from its board context menu.
    // Open editing through the shipped settings UI instead.
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    const settings = page.getByRole("dialog", { name: "Settings", exact: true });
    await settings.getByRole("button", { name: "Visual", exact: true }).click();
    await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
    const handle = page.locator('[data-flex-splitter="bottom"]');
    await expect(handle).toBeVisible();
    const boundaryError = async () => {
      const seam = (await battlefield.boundingBox())!;
      const grip = (await handle.boundingBox())!;
      return Math.abs(grip.y + grip.height / 2 - (seam.y + seam.height));
    };
    await expect.poll(boundaryError).toBeLessThan(0.6);
    const before = (await handle.boundingBox())!;
    const center = { x: before.x + before.width / 2, y: before.y + before.height / 2 };
    await page.mouse.move(center.x, center.y);
    await page.mouse.down();
    await page.mouse.move(center.x, center.y - 120);
    await page.mouse.up();
    await expect.poll(async () => {
      const box = (await battlefield.boundingBox())!;
      return Math.abs(box.y + box.height - (dockBefore.y - 120));
    }).toBeLessThan(0.6);
    // Reverting only the boundary measurement fails here: the dock did not move.
    await expect.poll(boundaryError).toBeLessThan(0.6);
    const dockAfter = (await dock.boundingBox())!;
    expect(dockAfter.y).toBeCloseTo(dockBefore.y, 0);
    expect(dockAfter.height).toBeCloseTo(dockBefore.height, 0);
  });
}

test("2 seats, compact height: focused opponent bounds Battle/support and preserves creature minimums", async ({ page }) => {
  await page.setViewportSize({ width: 844, height: 390 });
  await loadBoard(page, {
    seats: 2, cardSize: "large", withBattle: true,
    bands: { top: { pct: 6, pxCap: 40 }, bottom: { pct: 6, pxCap: 40 } },
  });
  const area = page.getByTestId("player-area-1");
  const lane = area.locator('[data-debug-label="Opp Creatures"]');
  const rows = area.locator('[data-debug-label="Middle Row"]').locator("../..");
  const battle = area.locator('[data-permanent-card="131"]');
  const support = area.locator('[data-permanent-card="121"]');
  const creatureFace = area.locator('[data-permanent-card="102"] [class*="h-[var(--card-h)]"]').first();
  // PlayerArea's compact focused cap is 40%, leaving 60% minus gap-0.5
  // (2px) for creatures, with no vertical padding. BattlefieldRow's compact
  // MIN_CARD_H is 56px (not the desktop 80px floor).
  await expect.poll(async () => {
    const areaBox = (await area.boundingBox())!;
    const rowBox = (await rows.boundingBox())!;
    const laneBox = (await lane.boundingBox())!;
    const face = (await creatureFace.boundingBox())!;
    return Math.max(
      rowBox.height - areaBox.height * 0.4,
      areaBox.height * 0.6 - 2 - laneBox.height,
      56 - laneBox.height,
      56 - face.height,
      rowBox.y + rowBox.height - laneBox.y,
      rowBox.y + rowBox.height - face.y,
      laneBox.y - face.y,
      face.y + face.height - (laneBox.y + laneBox.height),
      face.y + face.height - (areaBox.y + areaBox.height),
    );
  }).toBeLessThan(0.6);
  // Require real overflow and scroll movement, not just visible descendants:
  // removing the scroller must fail even if cards paint outside the cap.
  await expect.poll(() => rows.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(0);
  await rows.evaluate((element) => { element.scrollTop = 0; });
  await battle.scrollIntoViewIfNeeded();
  await expect(battle).toBeInViewport();
  const battleScrollTop = await rows.evaluate((element) => element.scrollTop);
  await support.scrollIntoViewIfNeeded();
  await expect(support).toBeInViewport();
  await expect.poll(() => rows.evaluate((element) => element.scrollTop)).toBeGreaterThan(battleScrollTop);
});

for (const seats of [2, 4] as const) {
  for (const viewport of [{ width: 1920, height: 1080 }, { width: 3840, height: 2160 }]) {
    test(`${seats} seats, ${viewport.width}px wide: focused opponent lands and support honor Card Size`, async ({ page }) => {
      await page.setViewportSize(viewport);
      await loadBoard(page, {
        seats, cardSize: "small",
        bands: { top: { pct: 6, pxCap: 40 }, bottom: { pct: 6, pxCap: 40 } },
      });
      const area = page.getByTestId("player-area-1");
      const middle = area.locator('[data-debug-label="Middle Row"]').locator("../..");
      const land = area.locator('[data-permanent-card="111"]');
      const support = area.locator('[data-permanent-card="121"]');
      let previousLandWidth = 0;
      let previousSupportWidth = 0;
      for (const cardSize of ["small", "medium", "large"] as const) {
        await changeCardSize(page, cardSize);
        await expect(land).toBeVisible();
        await expect(support).toBeVisible();
        // Strict painted growth, not merely an inherited CSS token. The
        // reviewed subtree override leaves both widths constant and fails.
        await expect.poll(async () => (await land.boundingBox())?.width ?? 0).toBeGreaterThan(previousLandWidth * 1.2);
        await expect.poll(async () => (await support.boundingBox())?.width ?? 0).toBeGreaterThan(previousSupportWidth * 1.2);
        const landBox = (await land.boundingBox())!;
        const supportBox = (await support.boundingBox())!;
        const rowBox = (await middle.boundingBox())!;
        // This fixture must be unconstrained: neither face is clipped/scrolled.
        expect(Math.min(landBox.y, supportBox.y)).toBeGreaterThanOrEqual(rowBox.y - 0.6);
        expect(Math.max(landBox.y + landBox.height, supportBox.y + supportBox.height)).toBeLessThanOrEqual(rowBox.y + rowBox.height + 0.6);
        previousLandWidth = landBox.width;
        previousSupportWidth = supportBox.width;
      }
    });
  }

  for (const bands of [undefined, { top: { pct: 30, pxCap: 1000 }, bottom: { pct: 30, pxCap: 1000 } }]) {
    test(`${seats} seats: ${bands ? "constrained" : "default-band"} 4K focused opponent retains a usable creature lane with a Battle`, async ({ page }) => {
      await page.setViewportSize({ width: 3840, height: 2160 });
      await loadBoard(page, { seats, bands, withBattle: true });
      const area = page.getByTestId("player-area-1");
      const lane = area.locator('[data-debug-label="Opp Creatures"]');
      const rows = area.locator('[data-debug-label="Middle Row"]').locator("../..");
      const battle = area.locator('[data-permanent-card="131"]');
      const support = area.locator('[data-permanent-card="121"]');
      const creature = area.locator('[data-permanent-card="102"]');
      const creatureFace = creature.locator('[class*="h-[var(--card-h)]"]').first();
      let previousBattleWidth = 0;
      for (const cardSize of ["small", "medium", "large"] as const) {
        await changeCardSize(page, cardSize);
        await battle.scrollIntoViewIfNeeded();
        await expect(battle).toBeInViewport();
        // Scrolling, not shrinking: the other-row permanent keeps Card Size.
        await expect.poll(async () => (await battle.boundingBox())?.width ?? 0).toBeGreaterThan(previousBattleWidth * 1.2);
        previousBattleWidth = (await battle.boundingBox())!.width;
        await support.scrollIntoViewIfNeeded();
        await expect(support).toBeInViewport();
        await expect(creature).toBeVisible();
        await expect.poll(async () => {
          const areaBox = (await area.boundingBox())!;
          const laneBox = (await lane.boundingBox())!;
          return laneBox.height / areaBox.height;
        }).toBeGreaterThan(0.4);
        await expect.poll(async () => (await creatureFace.boundingBox())?.height ?? 0).toBeGreaterThanOrEqual(80);
        // Wait for ResizeObserver sizing, not just the first CSS/fallback frame.
        // The single viewport bounds both the Battle and lands/support stack.
        await expect.poll(async () => {
          const areaBox = (await area.boundingBox())!;
          const rowBox = (await rows.boundingBox())!;
          const laneBox = (await lane.boundingBox())!;
          const face = (await creatureFace.boundingBox())!;
          const center = face.y + face.height / 2;
          return Math.max(
            rowBox.height - areaBox.height * 0.5,
            rowBox.y + rowBox.height - laneBox.y,
            rowBox.y + rowBox.height - face.y,
            laneBox.y - center,
            center - (laneBox.y + laneBox.height),
            face.y + face.height - (areaBox.y + areaBox.height),
          );
        }).toBeLessThan(0.6);
      }
    });
  }
}
