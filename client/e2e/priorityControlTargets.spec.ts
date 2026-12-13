/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import { expectReach44 } from "./hitTargetReach";

// Production chips, real WASM adapter, viewport layout and pointer hit testing.
const envelope: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
if (!envelope || typeof envelope !== "object" || !("data" in envelope)
  || !envelope.data || typeof envelope.data !== "object" || !("state" in envelope.data)
  || !envelope.data.state || typeof envelope.data.state !== "object") {
  throw new Error("StateUpdate contract fixture has no state");
}
const native = envelope.data.state as { players: Array<Record<string, unknown>> } & Record<string, unknown>;
const template = native.players[0];
const objectContract: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/game_object.json", import.meta.url), "utf8"));
if (!objectContract || typeof objectContract !== "object" || Array.isArray(objectContract)) {
  throw new Error("GameObject contract fixture is not an object");
}
// A nonempty hand keeps the neighbouring Hand chip mounted.
const FOREST = 1;
const forestCard = { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] };
const handForest = {
  ...objectContract,
  id: FOREST, card_id: 1, owner: 0, controller: 0, zone: "Hand",
  name: "Forest", base_name: "Forest",
  card_types: forestCard, base_card_types: forestCard,
  mana_cost: { type: "NoCost" }, base_mana_cost: { type: "NoCost" },
  power: null, base_power: null, toughness: null, base_toughness: null, loyalty: null, base_loyalty: null,
  color: [], base_color: [], keywords: [], base_keywords: [], abilities: [], base_abilities: [],
  trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
  replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1,
};
/** An untapped Forest on P0's battlefield: tapping it is a reversible step, which makes Undo available. */
const LAND = 2;
const battlefieldForest = { ...handForest, id: LAND, card_id: LAND, zone: "Battlefield", timestamp: LAND };

function stateFor(seats: number, land = false) {
  const ids = Array.from({ length: seats }, (_, id) => id);
  return {
    ...native,
    turn_number: 2, active_player: 0, phase: "PreCombatMain",
    ...(seats > 2 ? {
      format_config: { ...(native.format_config as Record<string, unknown>), format: "FreeForAll", starting_life: 40, min_players: 2, max_players: seats },
    } : {}),
    players: ids.map((id) => ({ ...template, id, library: [], hand: id === 0 ? [FOREST] : [], graveyard: [] })),
    seat_order: ids,
    objects: { [FOREST]: handForest, ...(land ? { [LAND]: battlefieldForest } : {}) },
    battlefield: land ? [LAND] : [], stack: [], exile: [], command_zone: [], next_object_id: land ? LAND + 1 : 2,
    priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
  };
}
const database = {
  forest: {
    name: "Forest", mana_cost: { type: "NoCost" }, card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
};

async function loadControl(page: Page, seats = 2, logPanelLastChoice?: "open" | "closed", land = false): Promise<Locator> {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((logPanelLastChoice) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, masterVolume: 0,
        sfxVolume: 0, musicVolume: 0, priorityPassingMode: "FullControl", cardPreviewMode: "side", boardBackground: "none",
        ...(logPanelLastChoice ? { logPanelLastChoice } : {}),
      },
    }));
  }, logPanelLastChoice);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(stateFor(seats, land)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  const control = page.getByTestId("bar-mode-chip").filter({ visible: true });
  await expect(control).toBeVisible();
  return control;
}

const MODE_NAMES = ["Full control", "Normal", "Fewer stops", "Auto-pass"];
const LAYOUTS = [
  { name: "desktop", viewport: { width: 1440, height: 900 }, touch: false },
  { name: "1440p", viewport: { width: 2560, height: 1440 }, touch: false },
  { name: "4K", viewport: { width: 3840, height: 2160 }, touch: false },
  { name: "short desktop", viewport: { width: 1280, height: 450 }, touch: false },
  { name: "phone landscape", viewport: { width: 844, height: 390 }, touch: true },
  { name: "phone portrait", viewport: { width: 390, height: 844 }, touch: true },
  { name: "tablet portrait", viewport: { width: 820, height: 1180 }, touch: true },
  { name: "tablet landscape", viewport: { width: 1180, height: 820 }, touch: true },
];

for (const layout of LAYOUTS) test.describe(layout.name, () => {
  test.use({ viewport: layout.viewport, hasTouch: layout.touch });
  // The rail depends on the seat count only through its width, so every layout
  // takes the full table and one of each pointer takes the smaller ones.
  for (const seats of layout.name === "desktop" || layout.name === "tablet portrait" ? [2, 3, 4] : [4]) {
    test(`one mode chip, one Manual chip and a readable menu with ${seats} seats`, async ({ page }) => {
      const chip = await loadControl(page, seats);
      const manual = page.getByTestId("bar-manual").filter({ visible: true });
      await expect(chip).toHaveCount(1);
      await expect(manual).toHaveCount(1);
      await expect(chip).toHaveAccessibleName("Priority control: Full control");
      await expect(chip).toHaveAccessibleDescription("Stops every time you receive priority.");
      expect(await chip.textContent()).toBe("");
      const rail = page.locator('[data-flex-zone="actionRail"]');
      await expect(rail.getByRole("button", { name: /^(Full control|Normal|Fewer stops|Auto-pass)$/ })).toHaveCount(0);
      if (layout.viewport.width >= 1024) {
        const host = layout.viewport.height < 500 ? page.getByTestId("action-column") : page.locator("[data-player-bar-layout]");
        await expect(host.getByTestId("bar-mode-chip")).toBeVisible();
        if (layout.viewport.height >= 500) {
          await expect(rail.getByTestId("bar-mode-chip")).toHaveCount(0);
          await expect(rail.getByTestId("bar-manual")).toHaveCount(0);
        }
      } else {
        const host = layout.viewport.height > layout.viewport.width ? page.locator("[data-mobile-action-left]") : page.getByTestId("action-rail-status-row");
        await expect(host.getByTestId("bar-mode-chip")).toBeVisible();
        const phase = host.getByRole("button", { name: /^Current phase:/ });
        await expect(phase).toContainText("Main 1");
        expect(await phase.evaluate((button) => button.scrollWidth <= button.clientWidth)).toBe(true);
        const phaseBox = (await phase.boundingBox())!, modeBox = (await chip.boundingBox())!;
        expect(modeBox.x).toBeGreaterThanOrEqual(phaseBox.x + phaseBox.width);
        expect(Math.abs(modeBox.y + modeBox.height / 2 - phaseBox.y - phaseBox.height / 2)).toBeLessThan(1);
      }

      // Measure the drawn faces, not the coarse pointer's larger tap boxes.
      const modeBox = (await chip.locator(":scope > span").first().boundingBox())!, manualBox = (await manual.locator(":scope > span").first().boundingBox())!;
      expect(Math.abs(manualBox.x - modeBox.x - modeBox.width - (layout.touch ? 4 : 2) * modeBox.width / 28)).toBeLessThan(1);
      await chip.click();
      const menu = page.getByRole("menu", { name: "Priority control" });
      await expect(menu).toBeInViewport({ ratio: 1 });
      const rows = menu.getByRole("menuitemradio");
      await expect(rows).toHaveCount(4);
      expect(await rows.evaluateAll((buttons) => buttons.map((button) => button.getAttribute("aria-label")))).toEqual(MODE_NAMES);
      expect(await rows.evaluateAll((buttons) => buttons.map((button) => button.getAttribute("aria-checked")))).toEqual(["true", "false", "false", "false"]);
      await expect(menu.getByText("✓", { exact: true }).filter({ visible: true })).toHaveCount(1);
      for (const row of await rows.all()) {
        await row.scrollIntoViewIfNeeded();
        // The two-row corner panel is taller than main's one row, so on a 390px tall phone the chip sits
        // 40px higher and the menu scrolls inside the viewport: a row may stop up to 3% (1.3px of a 44px row) short of the edge.
        await expect(row).toBeInViewport({ ratio: layout.viewport.height < 500 && layout.viewport.width < 1024 ? 0.97 : 1 });
        await expect(row).toHaveAccessibleDescription(/\S/);
        expect(await row.evaluate((button) => Array.from(button.querySelectorAll("span"))
          .every((text) => text.scrollWidth <= text.clientWidth + 1))).toBe(true);
      }
      const menuBox = (await menu.boundingBox())!;
      expect(Math.abs(menuBox.width - Math.min(304 * modeBox.width / 28, layout.viewport.width - 16))).toBeLessThan(1);
      const triggerIcon = (await chip.locator("svg").boundingBox())!, menuIcon = (await rows.first().locator("svg").boundingBox())!;
      expect(Math.abs(triggerIcon.width - menuIcon.width)).toBeLessThan(1);
      await menu.getByRole("menuitemradio", { name: "Normal", exact: true }).click();
      await expect(menu).toHaveCount(0);
      await expect(chip).toHaveAccessibleName("Priority control: Normal");
      await expect(chip).toBeFocused();
      await manual.click();
      await expect(manual).toHaveAttribute("aria-pressed", "true");
      await manual.click();
      await expect(manual).toHaveAttribute("aria-pressed", "false");
      await chip.focus();
      await page.keyboard.press("Enter");
      await expect(menu.getByRole("menuitemradio", { name: "Normal", exact: true })).toBeFocused();
      await page.keyboard.press("ArrowDown");
      await expect(menu.getByRole("menuitemradio", { name: "Fewer stops", exact: true })).toBeFocused();
      await page.keyboard.press("Escape");
      await expect(menu).toHaveCount(0);
      await expect(chip).toBeFocused();
    });
  }
});

test.describe("touch-tablet reach", () => {
  test.use({ hasTouch: true });
  for (const viewport of [{ width: 1024, height: 768 }, { width: 1024, height: 1366 }, { width: 1180, height: 820 }, { width: 1366, height: 1024 }]) {
    for (const seats of viewport.width === 1024 && viewport.height === 768 ? [3, 4] : [4]) {
      test(`chips, menu items, Undo and phase tiles reach 44px at ${viewport.width}x${viewport.height}, ${seats} seats`, async ({ page }) => {
        await page.setViewportSize(viewport);
        const chip = await loadControl(page, seats, "open", true);
        expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(true);
        const bar = page.locator("[data-player-bar-layout]");
        await expectReach44(chip);
        await expectReach44(bar.getByTestId("bar-manual"));
        await chip.click();
        const rows = page.getByRole("menu").getByRole("menuitemradio");
        await expect(rows).toHaveCount(4);
        await expectReach44(rows);
        await page.keyboard.press("Escape");
        // A reversible step (a land tapped for mana) makes Undo available; a pass would close its window.
        await page.locator(`[data-object-id="${LAND}"]`).first().click();
        const undo = page.locator("[data-undo-button]");
        await expect(undo).toBeVisible();
        await expectReach44(undo);
        const current = bar.locator('[data-phase-current="true"]:visible');
        await expect(current).toHaveCount(1);
        await expect(current).toBeVisible();
        await expectReach44(current);
        const tiles = bar.getByRole("button", { name: /^Phase stop:/ }).filter({ visible: true });
        await expectReach44(tiles);
        const overflow = bar.getByRole("button", { name: /Open phase stop settings\.$|^Show more bar details$/ }).filter({ visible: true });
        if (await overflow.count()) {
          await overflow.first().click();
          const stops = page.getByTestId("bar-phase-stops").getByRole("button");
          await expect(stops).toHaveCount(11);
          await expectReach44(stops);
        } else {
          await expect(tiles).toHaveCount(11);
        }
        await page.keyboard.press("Escape");
        await undo.click();
        await expect(undo).toBeHidden();
      });
    }
  }
});

// Every screen size, pointer and seat count the rail's mode tiles were checked
// at, now against the controls that replaced them.
for (const [width, height, touch] of [
  [744, 1133, true], [820, 1180, true], [1024, 1366, true], [1366, 1024, true], [1180, 820, true], [1024, 768, true],
  [1024, 1366, false], [1440, 900, false], [1920, 1080, false], [2560, 1440, false], [3840, 2160, false],
] as const) test.describe(`the chips and menu take 44px at ${width}x${height} by ${touch ? "touch" : "mouse"}`, () => {
  test.use({ hasTouch: touch });
  for (const seats of [2, 3, 4]) {
    test(`with ${seats} seats`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      const chip = await loadControl(page, seats);
      expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(touch);
      await expectReach44(chip);
      await expectReach44(page.getByTestId("bar-manual").filter({ visible: true }));
      await chip.click();
      const rows = page.getByRole("menu", { name: "Priority control" }).getByRole("menuitemradio");
      await expect(rows).toHaveCount(4);
      await expectReach44(rows);
    });
  }
});

// Main's desktop phase stops were 32px square; the 28px tiles keep that click.
for (const [width, height] of [[1440, 900], [1920, 1080]] as const) {
  test(`the phase stops take a 32px click at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadControl(page, 2);
    const tiles = page.locator("[data-player-bar-layout]").getByRole("button", { name: /^Phase stop:/ }).filter({ visible: true });
    await expect(tiles.first()).toBeVisible();
    const missed = await tiles.evaluateAll((buttons) => buttons.filter((button) => {
      const box = button.getBoundingClientRect();
      const cx = box.left + box.width / 2, cy = box.top + box.height / 2;
      // 15px: Chromium's 1x1px hit area gives a half pixel inside to a neighbour
      // that only touches.
      return [[cx - 15, cy], [cx + 15, cy], [cx, cy - 15], [cx, cy + 15]]
        .some(([x, y]) => !button.contains(document.elementFromPoint(x, y)));
    }).length);
    expect(missed).toBe(0);
  });
}
