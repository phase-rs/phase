import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";

import { gameObjectFactory } from "../src/test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../src/test/factories/gameStateFactory.ts";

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
const libraries = [0, 1, 2, 3].map((seat) => Array.from({ length: 20 }, (_, index) =>
  forest.inLibrary().ownedBy(seat).withId(200 + seat * 20 + index).params({ card_id: 1 }).build()));
const state = {
  ...nativeDefaults,
  ...gameStateFactory.withPlayers(...libraries.map((library, id) => ({
    id, library: library.map((object) => object.id), hand: id === 0 ? [1] : [],
  }))).withObjects(
    forest.inHand().ownedBy(0).withId(1).build(),
    ...[0, 1, 2, 3].map((seat) => bear.ownedBy(seat).withId(101 + seat).params({ card_id: 2 }).build()),
    ...[1, 2, 3].map((seat) => forest.onBattlefield().ownedBy(seat).withId(110 + seat).params({ card_id: 1 }).build()),
    ...libraries.flat(),
  ).priority(0).build(),
};
const database = {
  forest: {
    name: "Forest", mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: null,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: "2", toughness: "2", loyalty: null, defense: null, oracle_text: null,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
};

for (const layout of ["focused", "split"] as const) {
  for (const cardSize of ["small", "medium", "large"] as const) {
    test(`${layout}, ${cardSize}: painted board scales and resumes without changing saved bands`, async ({ page, context }) => {
      await page.emulateMedia({ reducedMotion: "reduce" });
      await page.setViewportSize({ width: 1920, height: 1080 });
      await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
      await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
      await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
      await page.addInitScript(({ layout, cardSize }) => {
        if (localStorage.getItem("phase-preferences") !== null) return;
        localStorage.setItem("phase-preferences", JSON.stringify({
          version: 41,
          state: {
            language: "en", cardSize, multiplayerBoardLayout: layout,
            multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier: 0,
            cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false,
            flexLayout: { gridBands: { top: { pct: 8, pxCap: 60 }, bottom: { pct: 30, pxCap: 240 } } },
          },
        }));
      }, { layout, cardSize });
      await page.goto("/");
      await page.getByRole("button", { name: "Load Game State", exact: true }).click();
      await page.getByRole("textbox").fill(JSON.stringify(state));
      await page.getByRole("button", { name: "Load", exact: true }).click();
      const area = page.getByTestId("player-area-0");
      await expect(area).toBeVisible();
      const card = area.locator('[data-object-id="101"]').first();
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
        await expect.poll(async () => grid.evaluate((element) => {
          const css = getComputedStyle(element);
          const tracks = css.gridTemplateRows.split(" ").map(Number.parseFloat);
          return tracks.at(-1);
        })).toBeGreaterThan(0);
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
        const face = await card.boundingBox();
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
      // A real background/foreground transition in addition to the unit test
      // that deliberately omits resize delivery during the hidden interval.
      const other = await context.newPage();
      await other.bringToFront();
      await page.setViewportSize({ width: 3840, height: 2160 });
      await page.bringToFront();
      await other.close();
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
      if (cardSize === "medium") {
        let previousOpponentHeight = 0;
        // In focused layout, constrain the live creature lane with large valid
        // saved bands and a land row: preference growth used to steal its height.
        // Split seats instead retain their explicit miniature scale.
        for (const next of ["small", "medium", "large"]) {
          await page.evaluate((cardSize) => {
            const value: unknown = JSON.parse(localStorage.getItem("phase-preferences") ?? "null");
            if (!value || typeof value !== "object" || !("state" in value)
              || !value.state || typeof value.state !== "object") throw new Error("No saved preferences");
            Object.assign(value.state, {
              cardSize,
              flexLayout: { gridBands: { top: { pct: 30, pxCap: 1000 }, bottom: { pct: 30, pxCap: 1000 } } },
            });
            localStorage.setItem("phase-preferences", JSON.stringify(value));
          }, next);
          await page.reload();
          const opponent = page.locator('[data-permanent-card="102"]');
          await expect(opponent).toBeVisible();
          const bounds = await opponent.boundingBox();
          expect(bounds).not.toBeNull();
          expect(bounds!.height).toBeGreaterThanOrEqual(previousOpponentHeight - 0.5);
          previousOpponentHeight = bounds!.height;
          if (layout === "split") {
            await expect.poll(() => page.getByTestId("player-area-1").evaluate((element) =>
              Number(getComputedStyle(element).getPropertyValue("--card-size-scale")),
            )).toBe(0.62);
          }
        }
      }
      await page.getByRole("button", { name: "Game menu", exact: true }).click();
      await page.getByRole("button", { name: "Main Menu", exact: true }).click();
      await expect(area).not.toBeVisible();
      expect(await page.evaluate(() => document.documentElement.style.getPropertyValue("--screen-scale"))).toBe("");
      await test.info().attach("painted-bounds.json", { body: JSON.stringify(readings, null, 2), contentType: "application/json" });
    });
  }
}
