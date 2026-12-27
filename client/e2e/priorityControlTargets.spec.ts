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
function stateFor(seats: number, phase = "PreCombatMain") {
  const ids = Array.from({ length: seats }, (_, id) => id);
  return {
    ...native,
    turn_number: 2, active_player: 0, phase,
    ...(seats > 2 ? {
      format_config: { ...(native.format_config as Record<string, unknown>), format: "FreeForAll", starting_life: 40, min_players: 2, max_players: seats },
    } : {}),
    players: ids.map((id) => ({ ...template, id, library: [], hand: id === 0 ? [FOREST] : [], graveyard: [] })),
    seat_order: ids,
    objects: { [FOREST]: handForest }, battlefield: [], stack: [], exile: [], command_zone: [], next_object_id: 2,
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

async function loadControl(page: Page, seats = 2, logPanelLastChoice?: "open" | "closed", phase?: string, railScale = 1, chip = true): Promise<Locator> {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ logPanelLastChoice, railScale }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, masterVolume: 0,
        sfxVolume: 0, musicVolume: 0, priorityPassingMode: "FullControl", cardPreviewMode: "side", boardBackground: "none",
        ...(logPanelLastChoice ? { logPanelLastChoice } : {}),
        ...(railScale !== 1 ? {
          flexLayout: { activePreset: "custom", widgets: {}, opponentHudByTableSize: {}, scales: { actionRail: railScale }, cellAlign: {} },
        } : {}),
      },
    }));
  }, { logPanelLastChoice, railScale });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(stateFor(seats, phase)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  const control = page.getByTestId("bar-mode-chip").filter({ visible: true });
  // A screen whose chip shows elsewhere waits for the board instead.
  if (chip) await expect(control).toBeVisible();
  else await expect(page.locator(CURRENT).first()).toBeAttached();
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
      // The bar places itself from its own measured size, so for a moment after the load the two faces can be read
      // from different layouts: read both faces in one frame, and accept the pair only when two consecutive frames
      // show the same geometry.
      const faces = () => page.evaluate(async () => {
        const face = (testId: string) => {
          const button = Array.from(document.querySelectorAll(`[data-testid="${testId}"]`)).find((node) => {
            const box = node.getBoundingClientRect();
            return box.width > 0 && box.height > 0 && getComputedStyle(node).visibility !== "hidden";
          });
          const span = button?.querySelector(":scope > span");
          if (!span) return null;
          const { left, top, width, height } = span.getBoundingClientRect();
          return { x: left, y: top, width, height };
        };
        const sample = () => {
          const mode = face("bar-mode-chip"), manual = face("bar-manual");
          return mode && manual ? { mode, manual } : null;
        };
        const nextFrame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
        await nextFrame();
        const previous = sample();
        await nextFrame();
        const next = sample();
        return JSON.stringify(next) === JSON.stringify(previous) ? next : null;
      });
      await expect.poll(async () => {
        const pair = await faces();
        if (!pair) return Infinity;
        const { mode, manual } = pair;
        return Math.abs(manual.x - mode.x - mode.width - (layout.touch ? 4 : 2) * mode.width / 28);
      }, { message: "px by which the gap between the mode face and the Manual face is off" }).toBeLessThan(1);
      await chip.click();
      const menu = page.getByRole("menu", { name: "Priority control" });
      await expect(menu).toBeVisible();
      // strip-pop-in scales both the menu and its icons; reduced motion has no entrance.
      await menu.evaluate(async (node) => {
        await Promise.all(node.getAnimations().map((animation) => animation.finished));
      });
      await expect(menu).toBeInViewport({ ratio: 1 });
      const rows = menu.getByRole("menuitemradio");
      await expect(rows).toHaveCount(4);
      expect(await rows.evaluateAll((buttons) => buttons.map((button) => button.getAttribute("aria-label")))).toEqual(MODE_NAMES);
      expect(await rows.evaluateAll((buttons) => buttons.map((button) => button.getAttribute("aria-checked")))).toEqual(["true", "false", "false", "false"]);
      await expect(menu.getByText("✓", { exact: true }).filter({ visible: true })).toHaveCount(1);
      for (const row of await rows.all()) {
        // Nearest-edge scrolling can round a fractional row bottom out of the scrollport.
        // Aim for the centre and require the entire row on screen.
        await row.evaluate((item) => item.scrollIntoView({ block: "center" }));
        await expect(row).toBeInViewport({ ratio: 1 });
        await expect(row).toHaveAccessibleDescription(/\S/);
        expect(await row.evaluate((button) => Array.from(button.querySelectorAll("span"))
          .every((text) => text.scrollWidth <= text.clientWidth + 1))).toBe(true);
      }
      // Compare the open menu to its live trigger, not the bar's pre-open scale.
      const widths = await menu.evaluate((menu) => {
        const trigger = document.querySelector('[data-testid="bar-mode-chip"][aria-expanded="true"] > span')!;
        return { menu: menu.getBoundingClientRect().width, mode: trigger.getBoundingClientRect().width };
      });
      expect(widths.mode).toBeGreaterThan(0);
      expect(Math.abs(widths.menu - Math.min(304 * widths.mode / 28, layout.viewport.width - 16))).toBeLessThan(1);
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
        const chip = await loadControl(page, seats, "open");
        expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(true);
        const bar = page.locator("[data-player-bar-layout]");
        await expectReach44(chip);
        await expectReach44(bar.getByTestId("bar-manual"));
        await chip.click();
        const rows = page.getByRole("menu").getByRole("menuitemradio");
        await expect(rows).toHaveCount(4);
        await expectReach44(rows);
        await page.keyboard.press("Escape");
        await page.locator('[data-flex-zone="actionRail"]').getByRole("button", { name: "Go to Combat", exact: true }).click();
        const undo = page.locator("[data-undo-button]");
        await expect(undo).toBeVisible();
        await expectReach44(undo);
        const current = bar.locator(CURRENT).filter({ visible: true });
        await expect(current).toHaveCount(1);
        await expect(current).toBeVisible();
        await expectReach44(current);
        const tiles = bar.getByRole("button", { name: /^Phase stop:/ }).filter({ visible: true });
        // At the strip's tightest fits the steps sit in group tiles (the mains stay single), or all behind one tile: such a step is the same
        // stop button one tap further, in its group's menu. Each group tile, and every member in its menu, is a 44px target; all eleven
        // steps are reached once, whichever way the bar arranges them.
        const groups = bar.locator("button[data-phase-group]").filter({ visible: true });
        if (await groups.count()) {
          if (await tiles.count()) await expectReach44(tiles);
          await expectReach44(groups);
          const seen = new Set(await tiles.evaluateAll((nodes) => nodes.map((node) => node.getAttribute("data-phase"))));
          for (let index = 0; index < await groups.count(); index++) {
            await groups.nth(index).click();
            const members = page.locator('[data-testid="two-mains-group-members"], [data-testid="bar-phase-stops"]').getByRole("button", { name: /^Phase stop:/ }).filter({ visible: true });
            await expect(members).not.toHaveCount(0);
            await expectReach44(members);
            for (const phase of await members.evaluateAll((nodes) => nodes.map((node) => node.getAttribute("data-phase")))) seen.add(phase);
            await page.keyboard.press("Escape");
            // The menu fades out before it unmounts: wait, or the next group's members are counted with this one's.
            await expect(members).toHaveCount(0);
          }
          expect(seen.size, "the eleven steps, once each").toBe(11);
        } else {
        await expectReach44(tiles);
        const overflow = bar.getByRole("button", { name: /Open phase stop settings\.$|^Steps(?:: \d+)?$/ }).filter({ visible: true });
        if (await overflow.count()) {
          await overflow.first().click();
          const stops = page.getByTestId("bar-phase-stops").getByRole("button");
          await expect(stops).toHaveCount(11);
          await expectReach44(stops);
        } else {
          await expect(tiles).toHaveCount(11);
        }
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

/** The current step's tile: `data-phase-now` in the slim bar (its one marked tile), `data-phase-current` in the rail and stacked strips. */
const CURRENT = "[data-phase-current='true'], [data-phase-now='true']";

/** Every tick in the page, and whether it is painted on the tile that owns it. */
const ticks = (page: Page) => page.locator(".phase-tick").evaluateAll((marks) => marks.map((mark) => {
  const tile = mark.closest("[data-phase-current='true'], [data-phase-now='true']");
  return {
    name: tile?.getAttribute("aria-label")?.split(".")[0] ?? "no tile",
    // The docked strip does not draw the tick (index.css: `[data-player-bar-slot] .phase-tick { display: none }`, as on the approved
    // 6183 build): its tiles carry none. Every other layout keeps main's tick, painted on the tile that owns it.
    drawn: getComputedStyle(mark).display !== "none",
  };
}));

for (const { name, width, height, strip, railScale } of [
  { name: "the slim bar", width: 1440, height: 900, strip: "[data-player-bar-layout]" },
  { name: "the 4K slim bar", width: 3840, height: 2160, strip: "[data-player-bar-layout]" },
  { name: "the short desktop's groups", width: 1280, height: 450, strip: "[data-testid='hud-phase-groups']" },
  { name: "the rail's combat strip", width: 900, height: 740, strip: "[data-flex-zone='actionRail'] [data-combat-phase-indicator]" },
  { name: "a shrunk rail's combat strip", width: 900, height: 740, strip: "[data-flex-zone='actionRail'] [data-combat-phase-indicator]", railScale: 0.7 },
]) {
  test(`a combat step's one tick belongs to its tile in ${name}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadControl(page, 2, "closed", "BeginCombat", railScale);
    const current = page.locator(strip).locator(CURRENT).filter({ visible: true });
    await expect(current).toHaveCount(1);
    const label = (await current.getAttribute("aria-label"))!.split(".")[0];
    // The slim bar's tiles carry no tick at all (its current tile is marked by the gliding highlight); the rail's and stacked strips
    // keep main's one mark, painted. Either way: never more than the one, and on the current tile.
    const slim = strip === "[data-player-bar-layout]";
    await expect.poll(() => ticks(page)).toEqual(slim ? [] : [{ name: label, drawn: true }]);
    expect(await current.evaluate((tile) => tile.querySelectorAll(".phase-tick").length)).toBe(slim ? 0 : 1);
  });
}

// The strips show by CSS breakpoints in rem; at another default font size those differ from the
// 1024px a width check in script reads. The one tick still sits on the current tile that shows, or
// there is none. 900x740: the rail's strip; 1100x450 (a short desktop): the stacked row; 1200x740
// at 20px: the slim bar and the rail's strip both show, and only one of them has the tick.
for (const [width, height, fontSize, exactlyOne] of [[900, 740, 16, true], [900, 740, 12, false], [1100, 450, 16, true], [1100, 450, 20, false], [1200, 740, 20, false]] as const) {
  test(`at ${width}x${height} with a ${fontSize}px default font, the only tick is on the current tile that shows`, async ({ page }) => {
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Page.setFontSizes", { fontSizes: { standard: fontSize, fixed: fontSize } });
    await page.setViewportSize({ width, height });
    await loadControl(page, 2, "closed", "BeginCombat", 1, false);
    // The breakpoint really moved: 64rem is 1024px only at a 16px default.
    expect(await page.evaluate(() => matchMedia("(width < 64rem)").matches)).toBe(width < 64 * fontSize);
    const placed = () => page.locator(".phase-tick").evaluateAll((marks, current) => marks.map((mark) =>
      mark.closest(current)?.checkVisibility() ?? false), CURRENT);
    if (exactlyOne) await expect.poll(placed).toEqual([true]);
    else {
      await page.waitForTimeout(300);
      const now = await placed();
      expect(now.filter((shown) => !shown), "a tick on a hidden tile").toEqual([]);
      expect(now.length).toBeLessThanOrEqual(1);
    }
  });
}

// A portrait phone shows no strip; a landscape phone is a short screen, where the rail's
// strip hides itself and the status row's chip names the step. Neither keeps a tick.
for (const [width, height] of [[390, 844], [812, 375]] as const) {
  test(`a ${width}x${height} phone with no inline strip has no tick, and opening its stop sheet adds none`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadControl(page, 2, "closed", "BeginCombat");
    await expect(page.locator(".phase-tick")).toHaveCount(0);
    await page.getByRole("button", { name: /^Current phase:/ }).filter({ visible: true }).click();
    await expect(page.getByRole("dialog")).toBeVisible();
    await expect(page.locator(".phase-tick")).toHaveCount(0);
  });
}

test("the bar and the priority controls stay mounted while the inline stops give way and return", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  const chip = await loadControl(page, 2, "closed", "BeginCombat");
  const bar = page.locator("[data-player-bar-layout]");
  const stops = bar.getByTestId("bar-phase-tiles").getByRole("button").filter({ visible: true });
  const pass = page.getByRole("button", { name: "End turn", exact: true });
  for (const node of [bar, chip, pass]) await node.evaluate((element) => element.setAttribute("data-same-node", ""));
  for (const [width, inline] of [[1920, true], [1024, false], [1920, true]] as const) {
    await page.setViewportSize({ width, height: 1080 });
    // At 1024 the eleven steps fold into five tiles (the two mains and three group tiles); none is hidden.
    await expect(stops).toHaveCount(inline ? 11 : 5);
    // Nothing is painted, and any mark is on the current tile that shows, not on the arrangement the resize hid.
    await expect.poll(async () => (await ticks(page)).filter((tick) => tick.drawn).length).toBe(0);
    expect((await ticks(page)).length).toBeLessThanOrEqual(1);
    const shown = bar.locator(CURRENT).filter({ visible: true });
    await expect(shown).toHaveCount(1);
    await expect(shown.locator(".phase-tick")).toHaveCount(0);
    for (const node of [bar, chip, pass]) await expect(node).toHaveAttribute("data-same-node", "");
    await pass.click({ trial: true });
    await chip.click();
    await expect(page.getByRole("menu").getByRole("menuitemradio")).toHaveCount(4);
    await page.keyboard.press("Escape");
    if (!inline) {
      await bar.locator("button[data-phase-group]").filter({ visible: true }).first().click();
      await expect(page.getByTestId("two-mains-group-members").getByRole("button", { name: /^Phase stop:/ })).not.toHaveCount(0);
      // No menu takes a tick either.
      await expect(page.locator(".phase-tick")).toHaveCount(0);
      await page.keyboard.press("Escape");
    }
  }
});
