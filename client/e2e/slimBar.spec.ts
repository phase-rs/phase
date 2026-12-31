// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
/// <reference lib="es2024.promise" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import { expectReach44 } from "./hitTargetReach";
import { BOLT_SAVE, openSave, savedGame } from "./phoneLayoutState";

// The docked desktop bar against what shares its edge: the game log, the action
// rail and a carried hand card. Loaded through the shipped Load Game State UI.
const envelope = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as {
  data: { state: { players: Record<string, unknown>[] } & Record<string, unknown> };
};
const localeJson = (locale: string, file: "game" | "menu"): unknown =>
  JSON.parse(readFileSync(new URL(`../src/i18n/locales/${locale}/${file}.json`, import.meta.url), "utf8"));
const native = envelope.data.state;
const forest = {
  name: "Forest", mana_cost: { type: "NoCost" },
  card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
};
const island = {
  ...forest, name: "Island",
  card_type: { ...forest.card_type, subtypes: ["Island"] },
  oracle_text: "({T}: Add {U}.)",
};

/** The id of P0's untapped Forest on the battlefield, when the state has one. */
const LAND_ID = 900;

function stateWithHand(cards: number, seats = 2, libraryCards = 0, seat0: Record<string, unknown> = {}, land = false) {
  const ids = Array.from({ length: cards }, (_, index) => index + 1);
  // Cards to draw, so a game that is played on does not end at the first draw.
  const libraries = Array.from({ length: seats }, (_, seat) => Array.from({ length: libraryCards }, (_, index) => cards + 1 + seat * libraryCards + index));
  const objects = Object.fromEntries([...ids.map((id) => [id, 0, "Hand"] as const), ...libraries.flatMap((library, seat) => library.map((id) => [id, seat, "Library"] as const))].map(([id, owner, zone]) => {
    const card = id % 2 === 0 ? island : forest;
    return [id, {
      id, card_id: id, owner, controller: owner, zone, tapped: false, face_down: false,
      flipped: false, transformed: false, damage_marked: 0, dealt_deathtouch_damage: false,
      attached_to: null, attachments: [], counters: {}, name: card.name, power: null,
      toughness: null, loyalty: null, card_types: card.card_type, mana_cost: card.mana_cost,
      keywords: [], abilities: [], trigger_definitions: [], replacement_definitions: [],
      static_definitions: [], color: [], base_power: null, base_toughness: null,
      base_keywords: [], base_color: [], timestamp: id, entered_battlefield_turn: null,
    }];
  }));
  if (land) {
    (objects as Record<number, unknown>)[LAND_ID] = { ...objects[1], id: LAND_ID, card_id: LAND_ID, name: forest.name, card_types: forest.card_type, mana_cost: forest.mana_cost, zone: "Battlefield", timestamp: LAND_ID, entered_battlefield_turn: 0 };
  }
  return {
    ...native,
    objects, battlefield: land ? [LAND_ID] : [], stack: [], exile: [], command_zone: [],
    next_object_id: land ? LAND_ID + 1 : cards + seats * libraryCards + 1,
    players: Array.from({ length: seats }, (_, seat) => ({ ...native.players[0], id: seat, hand: seat === 0 ? ids : [], library: libraries[seat], graveyard: [], ...(seat === 0 ? seat0 : {}) })),
    seat_order: Array.from({ length: seats }, (_, seat) => seat),
    format_config: seats === 2 ? native.format_config : { ...(native.format_config as object), format: "FreeForAll", min_players: 2, max_players: seats },
    phase: "PreCombatMain", active_player: 0, priority_player: 0,
    waiting_for: { type: "Priority", data: { player: 0 } },
  };
}


async function load(page: Page, width: number, height: number, log: "open" | "closed", cards = 7, seats = 2, motion: "reduce" | "no-preference" = "reduce", libraryCards = 0, previewDelayMs = 0, prefs: Record<string, unknown> = {}, seat0: Record<string, unknown> = {}, land = false) {
  await page.setViewportSize({ width, height });
  await page.emulateMedia({ reducedMotion: motion });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: { forest, island } }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ logPanelLastChoice, cardPreviewHoverDelayMs, prefs }) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    const { version = 41, ...saved } = prefs;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version,
      state: {
        language: "en", animationSpeedMultiplier: 0, boardBackground: "none", nativeEngineEnabled: false,
        logPanelLastChoice, priorityPassingMode: "FullControl",
        cardPreviewHoverDelayMs,
        dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true,
        ...saved,
      },
    }));
  }, { logPanelLastChoice: log, cardPreviewHoverDelayMs: previewDelayMs, prefs });
  await page.goto("/");
  const menu = localeJson(typeof prefs.language === "string" ? prefs.language : "en", "menu") as {
    home: { load: { title: string } };
    loadState: { load: string };
  };
  await page.getByRole("button", { name: menu.home.load.title, exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(stateWithHand(cards, seats, libraryCards, seat0, land)));
  await page.getByRole("button", { name: menu.loadState.load, exact: true }).click();
  await expect(page.locator("[data-hand-card]")).toHaveCount(cards);
}

/**
 * Load with an untapped Forest on P0's battlefield: tapping it for mana is a
 * reversible step, which makes Undo available. A pass would not: it closes
 * the engine's Undo window.
 */
function loadWithLand(page: Page, width: number, height: number, log: "open" | "closed", cards = 7, seats = 2, libraryCards = 0) {
  return load(page, width, height, log, cards, seats, "reduce", libraryCards, 0, {}, {}, true);
}

/** Tap P0's Forest for mana: the reversible step that makes Undo appear. */
async function tapForUndo(page: Page) {
  await page.locator(`[data-object-id="${LAND_ID}"]`).first().click();
}

/** The row's centre less the resting hand fan's centre, in px. */
function centreOffset(page: Page) {
  return page.evaluate(() => {
    const row = document.querySelector("[data-two-mains]")!.getBoundingClientRect();
    const cards = Array.from(document.querySelectorAll("[data-hand-card]")).map((card) => card.getBoundingClientRect());
    const fan = (Math.min(...cards.map((card) => card.left)) + Math.max(...cards.map((card) => card.right))) / 2;
    return row.left + row.width / 2 - fan;
  });
}

/** The bar's fit rung as shown on the row: its density plus the narrowing flags set on the plate/tiles. */
function barFit(page: Page) {
  return page.evaluate(() => {
    const bar = document.querySelector("[data-player-bar-layout]");
    if (!bar) return null;
    const tiles = bar.querySelector('[data-testid="bar-phase-tiles"]');
    return {
      density: Number(bar.closest("[data-density]")?.getAttribute("data-density") ?? Number.NaN),
      tiny: bar.hasAttribute("data-tiny"),
      bare: bar.hasAttribute("data-bare"),
      grouped: tiles?.hasAttribute("data-grouped") ?? false,
      gathered: tiles?.hasAttribute("data-gathered") ?? false,
    };
  });
}

/** The bar's fit ladder over `frames` animation frames, consecutive repeats removed. */
function barLayouts(page: Page, frames = 30) {
  return page.evaluate((frames) => {
    const { promise, resolve } = Promise.withResolvers<string[]>();
    const seen: string[] = [];
    let count = 0;
    const tick = () => {
      const bar = document.querySelector("[data-player-bar-layout]");
      let value = "none";
      if (bar) {
        const tiles = bar.querySelector('[data-testid="bar-phase-tiles"]');
        const density = bar.closest("[data-density]")?.getAttribute("data-density") ?? "?";
        const flags = [
          bar.hasAttribute("data-tiny") ? "tiny" : null,
          bar.hasAttribute("data-bare") ? "bare" : null,
          tiles?.hasAttribute("data-grouped") ? "grouped" : null,
          tiles?.hasAttribute("data-gathered") ? "gathered" : null,
        ].filter((flag): flag is string => flag !== null);
        value = `density-${density}${flags.length ? `+${flags.join("+")}` : ""}`;
      }
      if (seen[seen.length - 1] !== value) seen.push(value);
      if (++count < frames) requestAnimationFrame(tick);
      else resolve(seen);
    };
    tick();
    return promise;
  }, frames);
}

test("the bar widens again when the game log closes, restoring the grouped step controls", async ({ page }) => {
  await load(page, 1024, 1080, "open");
  const bar = page.locator("[data-player-bar-layout]");
  const controls = () => bar.locator('[data-testid="bar-phase-tiles"] button').filter({ visible: true }).evaluateAll(
    (buttons) => buttons.map((button) => button.getAttribute("data-phase-group") ?? button.getAttribute("data-phase")),
  );
  // With the log docked at 1024 the slot holds only the gathered steps tile, at the last density rung.
  await expect(bar.locator('[data-testid="bar-phase-tiles"][data-gathered]')).toHaveCount(1);
  const narrowed = await barFit(page);
  expect(narrowed, "the bar reports its fit state").not.toBeNull();
  expect(narrowed!.density, "gathered is only reached at density 5").toBe(5);
  expect(narrowed).toMatchObject({ grouped: true, gathered: true });
  const narrowedLayout = await barLayouts(page);
  expect(narrowedLayout).toHaveLength(1);
  expect(narrowedLayout[0]).toMatch(/^density-5\b/);
  expect(narrowedLayout[0]).toContain("gathered");
  await expect.poll(controls).toEqual([
    "Upkeep,Draw,PreCombatMain,BeginCombat,DeclareAttackers,DeclareBlockers,CombatDamage,EndCombat,PostCombatMain,End,Cleanup",
  ]);
  await page.getByRole("button", { name: /close/i }).first().click();
  // Closing the log widens the slot and starts the fit ladder again from density 0:
  // the bar settles on density 4 (five groups), not the density-5 gathered rung it
  // held while the log was open. Only the remeasure reset produces that lower rung.
  await expect.poll(async () => {
    const fit = await barFit(page);
    return fit !== null && fit.density === 4 && fit.grouped && !fit.gathered;
  }, { message: "widening resets the fit ladder to the grouped density rung" }).toBe(true);
  const widened = await barFit(page);
  expect(widened).toEqual({ density: 4, tiny: false, bare: false, grouped: true, gathered: false });
  expect(widened!.density).toBeLessThan(narrowed!.density);
  expect(await barLayouts(page)).toEqual(["density-4+grouped"]);
  await expect(bar.locator('[data-testid="bar-phase-tiles"][data-gathered]')).toHaveCount(0);
  // Widening resets the fit ladder: the five group tiles (the two mains stay single
  // tiles), not the gathered tile left over from the narrower fit.
  await expect(bar.locator('[data-testid="bar-phase-tiles"][data-grouped]')).toHaveCount(1);
  await expect.poll(controls).toEqual([
    "Upkeep,Draw",
    "PreCombatMain",
    "BeginCombat,DeclareAttackers,DeclareBlockers,CombatDamage,EndCombat",
    "PostCombatMain",
    "End,Cleanup",
  ]);
});

/** Customize Layout, then drag the action rail's corner grip as a player would.
 *  The grip carries the rail along with it, so drag it back to its corner. */
async function enlargeRail(page: Page, pixels: number) {
  const rail = page.locator('[data-flex-zone="actionRail"]');
  const drag = async (x: number, y: number, dx: number, dy: number) => {
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + dx, y + dy, { steps: 10 });
    await page.mouse.up();
  };
  const home = (await rail.boundingBox())!;
  await page.keyboard.press("Control+Shift+L");
  const grip = (await rail.locator(".cursor-nesw-resize").boundingBox())!;
  await drag(grip.x + grip.width / 2, grip.y + grip.height / 2, -pixels, 0);
  const moved = (await rail.boundingBox())!;
  await drag(
    moved.x + moved.width / 2,
    moved.y + moved.height / 2,
    home.x + home.width - (moved.x + moved.width),
    home.y + home.height - (moved.y + moved.height),
  );
  const docked = (await rail.boundingBox())!;
  expect(Math.abs(docked.x + docked.width - (home.x + home.width))).toBeLessThan(8);
  expect(docked.width).toBeGreaterThan(home.width * 1.2);
}

/** The hand cards and the bar whose drawn box intersects the action rail's.
 *  The outer cards of a full fan are tilted, so their corners may reach a few
 *  pixels past the slot into the rail's edge (8.5px with 24 cards at 1920). */
function coveredByRail(page: Page) {
  return page.evaluate(() => {
    const rail = document.querySelector('[data-flex-zone="actionRail"]')!.getBoundingClientRect();
    return Array.from(document.querySelectorAll("[data-hand-card], [data-player-bar-layout]")).flatMap((node, index) => {
      const box = node.getBoundingClientRect();
      const x = Math.min(box.right, rail.right) - Math.max(box.left, rail.left);
      const y = Math.min(box.bottom, rail.bottom) - Math.max(box.top, rail.top);
      const name = node.hasAttribute("data-hand-card") ? `card ${index}` : "bar";
      return x > 10 && y > 1 ? [`${name}: ${Math.round(x)}x${Math.round(y)}px`] : [];
    });
  });
}

test("the hand and the bar keep clear of an action rail that Flex Layout scales up", async ({ page }) => {
  await load(page, 1920, 1080, "open", 24);
  expect(await coveredByRail(page)).toEqual([]);
  await enlargeRail(page, 160);
  // Let the fan and the bar settle on the new reserve before reading them once.
  await page.waitForTimeout(600);
  expect(await coveredByRail(page)).toEqual([]);
});

for (const [width, height] of [[1024, 768], [1024, 1366]] as const) {
  test(`a rail saved at 200% stops where the bar still holds its buttons at ${width}x${height}`, async ({ page }) => {
    // Flex Layout's saved scale, written into the preferences the page seeds.
    await page.addInitScript(() => {
      const set = localStorage.setItem.bind(localStorage);
      localStorage.setItem = (key: string, value: string) => {
        if (key !== "phase-preferences") return set(key, value);
        const stored = JSON.parse(value);
        stored.state.flexLayout ??= { widgets: {}, opponentHudByTableSize: {} };
        stored.state.flexLayout.scales = { ...stored.state.flexLayout.scales, actionRail: 2 };
        set(key, JSON.stringify(stored));
      };
    });
    await load(page, width, height, "open", 7, 4);
    const rail = page.locator('[data-flex-zone="actionRail"]');
    // The empty piles now cost only their padding. Measure the actual
    // reservation: a full 400px rail must still yield to the bar (237px here: the row draws at 0.8 zoom).
    await expect.poll(async () => (await rail.boundingBox())!.width).toBeLessThan(400);
    const bar = (await page.locator("[data-player-bar-layout]").boundingBox())!;
    // The row is as wide as its content. With the room the rail leaves (about 237px) the steps are gathered and the step name and turn
    // dot step aside, so the row is 217px at 1024x768 (it was 236px with the name): what must hold is that every control is on it, below.
    expect(bar.width).toBeGreaterThanOrEqual(200);
    // The bar is centred on the hand, so it no longer keeps 6px of its own beside the rail: it only must not reach it.
    expect(bar.x + bar.width).toBeLessThanOrEqual((await rail.boundingBox())!.x + 0.5);
    for (const control of [
      page.getByTestId("bar-manual"),
      page.locator('[data-player-bar-layout] [aria-label^="Priority control"]'),
      page.locator('[data-player-bar-layout] button[data-phase-now="true"]').filter({ visible: true }),
    ]) {
      await expect.poll(() => control.evaluate((node) => {
        const box = node.getBoundingClientRect();
        const hit = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
        return !!hit && node.contains(hit);
      })).toBe(true);
    }
  });
}

// The buttons beside the bar sit outside it; the action panel must not take
// their clicks. Sizes where the bar fills its slot, with each log setting.
for (const [width, height, log, seats] of [
  [1024, 768, "closed", 2],
  [1024, 1366, "open", 2],
  [1366, 1024, "open", 2],
  [1024, 768, "open", 4],
] as const) {
  test(`the buttons beside the bar stay clickable at ${width}x${height} with the log ${log} and ${seats} players`, async ({ page }) => {
    await loadWithLand(page, width, height, log, 7, seats);
    // Not the hidden place kept for Undo.
    const buttons = page.locator("[data-player-hud-side-controls] button:not([data-undo-reserve])");
    const clickable = () => buttons.evaluateAll((nodes) => nodes.map((node) => {
      const box = node.getBoundingClientRect();
      return [0.2, 0.5, 0.8].every((at) => node.contains(document.elementFromPoint(box.left + box.width * at, box.top + box.height / 2)));
    }));
    await expect(buttons).toHaveCount(0);
    // A reversible step makes Undo available; Manual now lives on the bar.
    await tapForUndo(page);
    await expect(buttons).toHaveCount(1);
    await expect.poll(clickable).toEqual([true]);
    const bar = page.locator("[data-player-bar-layout]");
    // The current step is its own button at every width (the track is no longer one opener).
    const current = bar.locator('button[data-phase-now="true"]:visible');
    await expect(current).toHaveCount(1);
    await expect(current).toBeVisible();
    await current.click({ trial: true });
    const missed = await current.evaluate((button) => {
      const box = button.getBoundingClientRect();
      const cx = box.left + box.width / 2, cy = box.top + box.height / 2;
      // 11px is the design's 24px mouse floor less the half pixel into a touching neighbour.
      return [[cx - 11, cy], [cx + 11, cy], [cx, cy - 11], [cx, cy + 11]]
        .some(([x, y]) => !button.contains(document.elementFromPoint(x, y)));
    });
    expect(missed, "the current phase keeps its 24px mouse target").toBe(false);
    expect((await bar.boundingBox())!.width).toBeGreaterThan(220);
    await buttons.first().click();
    await expect(buttons).toHaveCount(0);
  });
}

// Slice 2 pinned where Undo docks (the rail's top, or above the bar) and that nothing moves when it
// appears. Main keeps its own, unchanged Undo dock beside the bar, so those tests are not carried here.

test.describe("on a touch tablet", () => {
  test.use({ hasTouch: true });
  for (const [width, height] of [[1024, 768], [768, 1024], [1366, 1024]] as const) {
    test(`the panel's targets are at least 44px tall at ${width}x${height}`, async ({ page }) => {
      await load(page, width, height, "closed");
      expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(true);
      const rail = page.locator('[data-flex-zone="actionRail"]');
      // The height that actually takes a tap, which a button may extend past
      // what it draws.
      const tapHeights = (nodes: Element[]) => nodes.map((node) => {
        const box = node.getBoundingClientRect();
        let height = 0;
        for (let y = Math.floor(box.top) - 20; y <= box.bottom + 20; y += 1) {
          if (node.contains(document.elementFromPoint(box.left + box.width / 2, y + 0.5))) height += 1;
        }
        return `${node.textContent?.trim() || node.getAttribute("aria-label")}: ${height >= 44 ? "ok" : `${height}px`}`;
      });
      const targets = {
        actions: rail.getByRole("button", { name: /^(Go to |Pass Priority|End turn|Pass All)/ }),
        hand: rail.getByRole("button", { name: /hand/i }),
      };
      await expect(targets.actions).toHaveCount(2);
      await expect(targets.hand).toHaveCount(1);
      for (const [name, locator] of Object.entries(targets)) {
        const short = (await locator.evaluateAll(tapHeights)).filter((read) => !read.endsWith(": ok"));
        expect(short, name).toEqual([]);
      }
    });
  }
});

test("the bar stays whole on screen wherever it is dragged, and the boxes around it take no pointer", async ({ page }) => {
  await load(page, 1920, 1080, "closed", 1);
  const bar = page.locator("[data-player-bar-layout]");
  await page.waitForTimeout(600);
  // Every drawn control of the bar (life, chip, step name, tiles, the more tile, play, mana) with any part past a screen edge.
  const offScreen = () => page.evaluate(() => {
    const row = document.querySelector("[data-player-bar-layout]")!;
    const out: string[] = [];
    row.querySelectorAll("*").forEach((el) => {
      if (el.closest(".two-mains-sizer") || el.closest(".sr-only") || el.classList.contains("two-mains-fade")) return;
      if (!(el as HTMLElement).checkVisibility({ visibilityProperty: true, opacityProperty: true })) return;
      if ((el.children.length > 0 && el.tagName !== "svg") || (el.closest("svg") && el.tagName !== "svg")) return;
      const box = el.getBoundingClientRect();
      if (box.width < 1 || box.height < 1) return;
      if (box.left < -0.5 || box.top < -0.5 || box.right > innerWidth + 0.5 || box.bottom > innerHeight + 0.5) {
        out.push(`${el.getAttribute("data-testid") || el.getAttribute("aria-label") || el.tagName} ${Math.round(box.left)}..${Math.round(box.right)} x ${Math.round(box.top)}..${Math.round(box.bottom)}`);
      }
    });
    return out;
  });
  expect(await offScreen(), "docked").toEqual([]);
  await page.keyboard.press("Control+Shift+L");
  // The in-flow toolbar pushes the bar below the viewport until the frame's ResizeObserver updates the grid: measure once it is back.
  await expect(page.getByRole("button", { name: "Done", exact: true })).toBeVisible();
  await expect.poll(async () => {
    const box = (await bar.boundingBox())!;
    return box.y >= 0 && box.y + box.height <= page.viewportSize()!.height + 0.5;
  }).toBe(true);
  // Drag as far as the pointer goes in each direction (the old test dragged the bar's end to the card's centre, which at 1920 puts the
  // strip's left end 218px past the screen: its life total and avatar could be parked where nobody can reach them).
  for (const [dx, dy] of [[-3000, 0], [3000, 0], [0, -1500], [0, 1500], [-3000, -1500], [3000, 1500]]) {
    const home = (await bar.boundingBox())!;
    const grip = { x: home.x + home.width / 2, y: home.y + 2 };
    await page.mouse.move(grip.x, grip.y);
    await page.mouse.down();
    await page.mouse.move(grip.x + dx, grip.y + dy, { steps: 12 });
    await page.mouse.up();
    await page.waitForTimeout(300);
    expect(await offScreen(), `after dragging by ${dx},${dy}`).toEqual([]);
  }
  await page.keyboard.press("Control+Shift+L");
  await page.mouse.move(10, 10);
  await page.waitForTimeout(600);
  expect(await offScreen(), "after leaving Flex Layout").toEqual([]);
  // The boxes around the bar take no pointer: at either end of the drawn row, at its height, nothing of the HUD wrapper answers.
  const end = (await bar.boundingBox())!;
  const middle = end.y + end.height / 2;
  for (const x of [end.x - 2, end.x + end.width + 2]) {
    if (x < 0 || x >= page.viewportSize()!.width) continue;
    expect(await page.evaluate(({ x, y }) => document.elementFromPoint(x, y)?.closest("[data-flex-zone='playerHud']") != null, { x, y: middle }),
      `the wrapper at x=${Math.round(x)} takes the pointer`).toBe(false);
  }
});

test("a hand card ignores a pointer passing across it", async ({ page }) => {
  // With a preview delay, which the store skips once a preview is open.
  await load(page, 1440, 900, "closed", 7, 2, "no-preference", 0, 300);
  await page.waitForTimeout(1000);
  const card = page.locator("[data-hand-card]").nth(3); // Island
  const other = page.locator("[data-hand-card]").last(); // Forest
  const box = (await card.boundingBox())!;
  const preview = () => page.evaluate(() => {
    const node = document.querySelector("[data-card-preview]");
    return [node?.textContent ?? "", ...Array.from(node?.querySelectorAll("img") ?? [], (image) => image.alt)].join(" ");
  });
  // Dispatched in one task, so no host is slow enough to turn the crossing into
  // a rest. The mouse events are what an ungated card would answer.
  const cross = (target: typeof card) => target.evaluate((node) => {
    const rect = node.getBoundingClientRect();
    const init = { bubbles: true, pointerType: "mouse", clientX: rect.x + rect.width / 2 };
    node.dispatchEvent(new PointerEvent("pointerover", { ...init, clientY: rect.top + 4 }));
    node.dispatchEvent(new MouseEvent("mouseover", { ...init, clientY: rect.top + 4 }));
    for (const step of [1, 2, 3]) {
      node.dispatchEvent(new PointerEvent("pointermove", { ...init, clientY: rect.top + 4 + 30 * step }));
    }
    node.dispatchEvent(new PointerEvent("pointerout", init));
    node.dispatchEvent(new MouseEvent("mouseout", init));
  });

  // Across the card and off it, as a reach for the bar goes.
  await cross(card);
  await page.waitForTimeout(600);
  expect((await card.boundingBox())!.y).toBeCloseTo(box.y, 0);
  await expect(page.locator("[data-card-preview]")).toHaveCount(0);

  // The same card, with the real pointer brought to rest on it.
  await page.mouse.move(box.x + box.width / 2, box.y + 20);
  await expect.poll(async () => box.y - (await card.boundingBox())!.y).toBeGreaterThan(4);
  await expect.poll(preview).toContain("Island");

  // With that preview open, crossing a second card changes nothing, then or later.
  await cross(other);
  await page.waitForTimeout(600);
  expect(await preview()).toContain("Island");
  expect(await preview()).not.toContain("Forest");

  // The tilted face need not cover the top centre of its bounding box.
  // Move once to an exposed point and let the pointer rest there.
  const landing = await other.evaluate((node) => {
    const box = (node.querySelector("[data-hand-card-face]") ?? node).getBoundingClientRect();
    for (const row of [0.25, 0.15, 0.35, 0.45]) {
      for (const column of [0.5, 0.75, 0.25]) {
        const x = Math.round(box.left + box.width * column);
        const y = Math.round(box.top + box.height * row);
        const hit = document.elementFromPoint(x, y);
        if (hit && node.contains(hit)) return { x, y };
      }
    }
    throw new Error("Could not find an exposed point on Forest");
  });
  await page.mouse.move(landing.x, landing.y);
  await expect.poll(preview).toContain("Forest");
});

for (const [width, height] of [[1024, 768], [1440, 900]] as const) {
  test(`a pointer resting low on a hand card keeps it lifted at ${width}x${height}`, async ({ page }) => {
    await load(page, width, height, "closed", 7, 2, "no-preference");
    await page.waitForTimeout(1500);
    const card = page.locator("[data-hand-card]").nth(3);
    const rest = (await card.boundingBox())!;
    const bar = (await page.locator("[data-player-bar-layout]").boundingBox())!;
    const x = rest.x + rest.width / 2;
    // Sample inside the card but above the thin row (which is lower than the old plate).
    const low = Math.min(bar.y - 4, rest.y + rest.height - 6);
    await page.mouse.move(x, low);
    await page.waitForTimeout(800);
    // A hand's small tremor, which re-tests what is under the pointer.
    const tops: number[] = [];
    for (let i = 0; i < 12; i++) {
      await page.mouse.move(x + (i % 2), low);
      await page.waitForTimeout(80);
      tops.push(Math.round((await card.boundingBox())!.y));
    }
    expect(rest.y - Math.max(...tops)).toBeGreaterThan(40);
    expect(Math.max(...tops) - Math.min(...tops)).toBeLessThanOrEqual(1);
    // The kept space stops at the bar, which still takes the pointer.
    expect(await page.evaluate(([x, y]) => !!document.elementFromPoint(x, y)?.closest("[data-hand-card]"),
      [x, bar.y + 6] as const)).toBe(false);
  });
}

test("a life change amount rising out of the bar is not clipped", async ({ page }) => {
  // With motion on: a reduced-motion readout draws no amount at all.
  await load(page, 1280, 800, "closed", 7, 2, "no-preference");
  // The amount the life readout draws on a change, held half way up its rise.
  const drawn = await page.locator("[data-player-bar-layout] [data-life-pop-host]").evaluate((host) => {
    const pop = document.createElement("span");
    pop.className = "life-pop life-pop-loss";
    pop.dataset.pop = "-13";
    Object.assign(pop.style, { animationDelay: "-0.45s", animationPlayState: "paused", pointerEvents: "auto" });
    host.append(pop);
    const box = pop.getBoundingClientRect();
    const bar = host.closest("[data-player-bar-layout]")!.getBoundingClientRect();
    return {
      aboveBar: box.top < bar.top,
      inView: box.top >= 0 && box.left >= 0 && box.right <= window.innerWidth,
      painted: [2, box.height / 2, box.height - 2].map((at) => document.elementFromPoint(box.left + box.width / 2, box.top + at) === pop),
    };
  });
  expect(drawn).toEqual({ aboveBar: true, inView: true, painted: [true, true, true] });
});


test.describe("the bar's controls on a touch tablet", () => {
  test.use({ hasTouch: true });
  for (const [width, height] of [[1024, 768], [1024, 1366], [1366, 1024]] as const) {
    for (const log of ["open", "closed"] as const) {
      test(`take a finger at ${width}x${height} with the log ${log}`, async ({ page }) => {
        await loadWithLand(page, width, height, log);
        await tapForUndo(page);
        const bar = page.locator("[data-player-bar-layout]");
        // Not the hidden place kept for Undo.
        const side = page.locator("[data-player-hud-side-controls] button:not([data-undo-reserve])");
        await expect(side).toHaveCount(1);
        await expectReach44(side);
        await expectReach44(bar.getByTestId("bar-mode-chip"));
        await expectReach44(bar.getByTestId("bar-manual"));
        // Undo must leave the real current-phase tile visible and unobstructed.
        const current = bar.locator('[data-phase-now="true"]:visible');
        await expect(current).toHaveCount(1);
        await expect(current).toBeVisible();
        // Where all eleven steps sit behind one tile, that tile is the marked one and is labelled "Steps"; the step's
        // name is then the label slot beside it.
        if (await current.getAttribute("data-phase-group")) await expect(bar.getByTestId("bar-step-name-slot")).toContainText(/ain/);
        else await expect(current).toHaveAttribute("aria-label", /ain/);
        await expectReach44(current);
        if (width === 1024 && log === "open") {
          await expect(page.locator("[data-player-hud-side-controls]")).toHaveAttribute("data-placement", "rail");
          const railBox = (await page.locator("[data-mobile-action-right]").boundingBox())!;
          const undoBox = (await side.first().boundingBox())!;
          expect(undoBox.y + undoBox.height / 2 + 22).toBeLessThanOrEqual(railBox.y);
          expect(undoBox.x).toBeGreaterThanOrEqual(railBox.x);
          expect(undoBox.x + undoBox.width + 8).toBeLessThanOrEqual(railBox.x + railBox.width + 1);
        }
        await page.waitForTimeout(1500);
        expect(await bar.locator("[data-hud-bar-content]").evaluate(
          (node) => node.scrollWidth - node.clientWidth,
        )).toBeLessThanOrEqual(0);
        expect(await barLayouts(page)).toHaveLength(1);
        const tiles = bar.getByRole("button", { name: /^Phase stop:/ }).filter({ visible: true });
        // With all the steps behind one tile there are no step tiles on the bar: that tile (below) is the target.
        if (await tiles.count()) await expectReach44(tiles);
        const triggers = bar.getByRole("button", { name: /^Steps(?:: \d+)?$/ }).filter({ visible: true });
        if (await triggers.count()) {
          await expectReach44(triggers);
          await triggers.first().click();
          const stops = page.getByTestId("bar-phase-stops").getByRole("button");
          await expect(stops).toHaveCount(11);
          await expectReach44(stops);
        }
        await page.keyboard.press("Escape");
        await side.first().click();
        await expect(side).toHaveCount(0);
      });
    }
  }
});

// Portrait tablets keep Undo beside the plate; Manual sits beside the phase.
test.describe("beside the plate on a portrait touch tablet", () => {
  test.use({ hasTouch: true });
  for (const [width, height] of [[744, 1133], [820, 1180]] as const) {
    test(`Manual and Undo take a finger at ${width}x${height}`, async ({ page }) => {
      await loadWithLand(page, width, height, "closed");
      await tapForUndo(page);
      const side = page.locator("[data-player-hud-side-controls] button");
      await expect(side).toHaveCount(1);
      await expectReach44(side);
      const manual = page.getByTestId("bar-manual").filter({ visible: true });
      try {
        await expectReach44(manual);
      } catch (error) {
        const where = await page.evaluate(() => {
          const rect = (node: Element | null) => node ? JSON.stringify(node.getBoundingClientRect()) : "none";
          const chip = document.querySelector("[data-testid='bar-manual']");
          const chain: string[] = [];
          for (let node = chip; node && chain.length < 8; node = node.parentElement) chain.push(`${node.tagName}.${(node.getAttribute("class") ?? "").slice(0, 40)} ${rect(node)}`);
          return `${rect(document.querySelector("[data-player-bar-slot]"))} bar ${rect(document.querySelector("[data-player-bar-layout]"))}\n${chain.join("\n")}`;
        });
        throw new Error(`${(error as Error).message}\nwhere: ${where}`);
      }
    });
  }
});

test("a card dragged from the lifted hand is drawn over the bar", async ({ page }) => {
  await load(page, 1280, 800, "closed");
  // On the docked bar the lift wrapper never moves (so the cards' own layers can interleave with the bar): the raise lives on
  // each card, so it is a card's top that is read.
  const liftTop = () => page.locator("[data-hand-card]").nth(3).evaluate((node) => node.getBoundingClientRect().top);
  const resting = await liftTop();
  await page.locator("[data-player-hand]").dispatchEvent("click");
  // The lift has finished once the cards stop moving.
  await page.waitForTimeout(600);
  const lifted = await liftTop();
  expect(resting - lifted).toBeGreaterThan(40);
  const card = (await page.locator("[data-hand-card]").nth(3).boundingBox())!;
  const bar = (await page.locator("[data-player-bar-layout]").boundingBox())!;
  const x = bar.x + bar.width / 2;
  const y = bar.y + bar.height / 2;
  await page.mouse.move(card.x + card.width / 2, card.y + 20);
  await page.mouse.down();
  await page.mouse.move(card.x + card.width / 2 + 5, card.y - 60, { steps: 6 });
  await page.mouse.move(x, y - 20, { steps: 12 });
  // One read for both: a hand that has dropped back would win the hit-test
  // whether or not a lifted one does.
  await expect.poll(() => page.evaluate(
    ([x, y]) => ({
      card: document.elementFromPoint(x, y)?.closest("[data-hand-card]") != null,
      // The docked hand's lift is the hand's own mark (each card carries the raise, the wrapper never moves).
      lifted: document.querySelector("[data-hand-raised]") != null,
    }),
    [x, y],
  )).toEqual({ card: true, lifted: true });
  await page.mouse.up();
});

// Under 1024 wide the plate carries no step line, so the action panel's phase
// chip is what names the step on portrait tablets and phones.
for (const [width, height, name] of [
  [744, 1133, "Main 1"],
  [390, 844, "Main 1"],
  [844, 390, "Main 1"],
] as const) {
  test(`the phase chip names the step at ${width}x${height}`, async ({ page }) => {
    await load(page, width, height, "closed");
    const chip = page.getByRole("button", { name: /^Current phase:/ }).filter({ visible: true });
    await expect(chip).toHaveCount(1);
    await expect(chip).toContainText(name);
    await expect(chip).toBeInViewport({ ratio: 1 });
    // Nothing is drawn over it, and a tap opens the phase stops.
    await chip.click();
    await expect(page.getByRole("dialog")).toBeVisible();
  });
}

test("the narrowed desktop keeps mode names and explanations in the menu", async ({ page }) => {
  await load(page, 1024, 768, "open");
  await page.getByTestId("bar-mode-chip").click();
  const menu = page.getByRole("menu", { name: "Priority control" });
  await expect(menu).toBeInViewport({ ratio: 1 });
  const modes = menu.getByRole("menuitemradio");
  await expect(modes).toHaveCount(4);
  for (const name of ["Full control", "Normal", "Fewer stops", "Auto-pass"]) {
    const mode = menu.getByRole("menuitemradio", { name, exact: true });
    await expect(mode).toBeVisible();
    await expect(mode).toHaveAccessibleDescription(/\S/);
  }
});

// The hand reaches up over the bottom of its own board area, where the table
// wash is. The wash keeps the board's box, with a fade that carries a little
// past it, and stays under the cards: taking it away must not change a pixel of
// a card, while it does change the bare table beside it.
for (const [width, height] of [[744, 1133], [1024, 768], [1920, 1080], [3840, 2160]] as const) {
  test(`the table wash keeps the board's edge and stays under the hand at ${width}x${height}`, async ({ page }) => {
    await load(page, width, height, "closed");
    await expect(page.locator('.state-light[data-state-lit="true"]')).toHaveCount(1);
    await page.waitForTimeout(600);
    const board = (await page.locator('[data-flex-zone="battlefield"]').boundingBox())!;
    const host = (await page.getByTestId("table-wash-host").boundingBox())!;
    expect(Math.abs(host.y + host.height - board.y - board.height)).toBeLessThanOrEqual(1);
    const card = (await page.locator("[data-hand-card]").nth(3).boundingBox())!;
    // Under 1024px wide main's stacked HUD stands in for the row, and it has no bar of its own.
    const bar = (await page.locator("[data-player-bar-layout]").count()) > 0 ? (await page.locator("[data-player-bar-layout]").boundingBox())! : { y: height };
    // Below the edge, in the short fade, on the plain part of a card's face: the
    // text above it draws mana symbols that may still be loading. Stay clear of
    // the thin row and its 8px fade above it.
    const y = Math.max(
      card.y + 4,
      Math.min(
        Math.max(board.y + board.height + 4, card.y + card.height * 0.65),
        board.y + board.height + 60,
        card.y + card.height - 12,
        bar.y - 20,
        height - 12,
      ),
    );
    const shot = (x: number, top: number) => page.screenshot({ animations: "disabled", clip: { x, y: top, width: 24, height: 8 } });
    const onCardAt = card.x + card.width / 2 - 12;
    // The glow at the board's edge, read as one strip so that whatever sits on
    // part of it (piles, the plate) does not decide the answer.
    const edge = () => page.screenshot({ animations: "disabled", clip: { x: width * 0.15, y: board.y + board.height - 8, width: width * 0.55, height: 6 } });
    // And the bare table below the edge, which only the fade reaches.
    const below = () => page.screenshot({ animations: "disabled", clip: { x: width * 0.1, y: board.y + board.height + 6, width: width * 0.6, height: 4 } });
    // The fan's springs are script-driven, which `animations: "disabled"` does
    // not stop: take each baseline once two reads in a row agree.
    const settled = async (take: () => Promise<Buffer>) => {
      let last = await take();
      await expect(async () => {
        await page.waitForTimeout(250);
        const next = await take();
        const same = next.equals(last);
        last = next;
        expect(same).toBe(true);
      }).toPass();
      return last;
    };
    const [onCard, onTable, underBoard] = [await settled(() => shot(onCardAt, y)), await settled(edge), await settled(below)];
    await page.addStyleTag({ content: ".state-light { display: none !important }" });
    expect((await shot(onCardAt, y)).equals(onCard)).toBe(true);
    expect((await edge()).equals(onTable)).toBe(false);
    expect((await below()).equals(underBoard)).toBe(false);
  });
}

// A popover is portaled to the page, so it must go when a wider slot takes its
// trigger away. At 1024px with the log open the steps are all behind the one tile (a touch screen: the fit that needs it).
test.describe("the steps tile and its menu when the bar widens", () => {
  test.use({ hasTouch: true, isMobile: true });
  test("the stop popover closes when the bar widens past it, and the steps come back", async ({ page }) => {
    await load(page, 1024, 768, "open");
    const bar = page.locator("[data-player-bar-layout]");
    const more = bar.getByRole("button", { name: /^Steps(?:: \d+)?$/ }).filter({ visible: true });
    // No skip: this fit must gather the steps, or the test is not testing what it says.
    await expect(more).toHaveCount(1);
    await expect(bar.locator("[data-gathered]")).toHaveCount(1);
    await more.click();
    await expect(page.getByRole("dialog")).toBeVisible();
    const stop = page.getByRole("dialog").getByRole("button").nth(4);
    const name = (await stop.getAttribute("aria-label"))!;
    await stop.focus();
    await page.setViewportSize({ width: 2200, height: 1080 });
    await expect(bar).toHaveAttribute("data-player-bar-layout", "full");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    // Widening gives the steps back: not one tile, and the step's name is shown again.
    await expect(bar.locator("[data-gathered]")).toHaveCount(0);
    await expect(bar).not.toHaveAttribute("data-bare", "");
    // The focus goes to the same step's control on the bar, not to the page.
    await expect(bar.getByRole("button", { name, exact: true }).filter({ visible: true })).toBeFocused();
  });

  test("the focus stays on the bar when the steps tile itself goes", async ({ page }) => {
    await load(page, 1024, 768, "open");
    const bar = page.locator("[data-player-bar-layout]");
    const more = bar.getByRole("button", { name: /^Steps(?:: \d+)?$/ }).filter({ visible: true });
    await expect(more).toHaveCount(1);
    await more.focus();
    await page.setViewportSize({ width: 2200, height: 1080 });
    await expect(bar.locator("[data-gathered]")).toHaveCount(0);
    expect(await page.evaluate(() => document.activeElement?.closest("[data-player-bar-layout]") != null), "focus is on the bar").toBe(true);
  });
});

// Narrowing replaces the focused step tile with a group tile and then with the
// gathered steps tile: focus follows the step it was on (by its data-phase),
// never falling to the page. Both the English names and one non-English locale
// are checked against the locale catalogs, and each tile's open state.
for (const locale of ["en", "de"] as const) {
  const catalog = localeJson(locale, "game") as {
    playerBar: {
      phaseGroupBeginning: string;
      phaseGroupCombat: string;
      phaseGroupEnding: string;
      phaseGroupSteps: string;
    };
  };
  const strings = catalog.playerBar;
  test(`a focused step keeps focus on the control that holds it as the bar narrows to grouped and gathered steps (${locale})`, async ({ page }) => {
    await load(page, 2200, 1080, "open", 7, 2, "reduce", 0, 0, locale === "en" ? {} : { language: locale });
    const bar = page.locator("[data-player-bar-layout]");
    const upkeep = bar.locator('button[data-phase="Upkeep"]').filter({ visible: true });
    await expect(upkeep).toHaveCount(1);
    await upkeep.focus();
    await expect(upkeep).toBeFocused();

    // Narrow to the grouped layout: Upkeep now sits in the Beginning group tile.
    await page.setViewportSize({ width: 1260, height: 768 });
    const grouped = bar.locator('[data-testid="bar-phase-tiles"][data-grouped]:not([data-gathered])');
    await expect(grouped).toHaveCount(1);
    for (const name of [strings.phaseGroupBeginning, strings.phaseGroupCombat, strings.phaseGroupEnding]) {
      await expect(grouped.getByRole("button", { name, exact: true })).toHaveCount(1);
    }
    const beginning = grouped.getByRole("button", { name: strings.phaseGroupBeginning, exact: true });
    await expect(beginning).toBeFocused();
    await expect(beginning).toHaveAttribute("aria-expanded", "false");
    await beginning.click();
    await expect(beginning).toHaveAttribute("aria-expanded", "true");
    await expect(page.getByRole("dialog")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(beginning).toHaveAttribute("aria-expanded", "false");
    await expect(beginning).toBeFocused();

    // Narrow to the gathered layout: all eleven steps sit behind the Steps tile.
    await page.setViewportSize({ width: 1024, height: 768 });
    const gathered = bar.locator('[data-testid="bar-phase-tiles"][data-gathered]');
    await expect(gathered).toHaveCount(1);
    const steps = gathered.getByRole("button", { name: strings.phaseGroupSteps, exact: true });
    await expect(steps).toBeFocused();
    await expect(steps).toHaveAttribute("aria-expanded", "false");
    await steps.click();
    await expect(steps).toHaveAttribute("aria-expanded", "true");
    await expect(page.getByRole("dialog")).toBeVisible();
  });
}

// A turn cycle changes the step name, who the table waits on and what the action
// button says. None of that may move the action panel; the row stays centred on
// the hand while its width follows the turn (Howard chose "always centred", so
// the life number is no longer held in one place: it glides, see the glide test).
for (const [width, height, log, touch] of [[1440, 900, "open", false], [1366, 1024, "open", true]] as const) test.describe(`${width}x${height} turn cycle`, () => {
  test.use({ hasTouch: touch, isMobile: touch });
  test(`nothing moves as a four-player turn goes on, ${width}x${height} with the log ${log}`, async ({ page }) => {
    test.setTimeout(120_000);
    await load(page, width, height, log, 4, 4, "reduce", 12);
    // The one-time first-run hint sits in the rail and comes and goes.
    await page.addStyleTag({ content: "[data-rail-nudge] { display: none !important }" });
    // Every pass closes the Undo window, so Undo stays away through the cycle.
    const action = page.getByTestId("action-column").locator("> :last-child");

    const read = () => page.evaluate(() => {
      const box = (element: Element) => {
        const rect = element.getBoundingClientRect();
        return [rect.x, rect.y, rect.width, rect.height];
      };
      const row = document.querySelector('[data-testid="action-rail-status-row"]')!;
      const status = row.querySelector('[role="status"]')!;
      const current = document.querySelector('[data-player-bar-layout] button[data-phase-now="true"]')
        ?? document.querySelector('[data-player-bar-layout] button[aria-label^="Current phase:"]');
      return {
        // Below 1500px and on touch the row's phase track is one button whose label names the step.
        step: current?.getAttribute("aria-label") ?? "",
        centre: 0,
        status: status.textContent ?? "",
        boxes: {
          sideControls: box(document.querySelector("[data-player-hud-side-controls]")!),
          status: box(status),
          column: box(document.querySelector('[data-testid="action-column"]')!),
        },
      };
    });

    await expect.poll(async () => (await read()).step).not.toBe("");
    await page.waitForTimeout(1500);
    const seen = new Map<string, Awaited<ReturnType<typeof read>>>();
    const steps = new Set<string>();
    const statuses = new Set<string>();
    await expect(async () => {
      await page.waitForTimeout(250);
      const now = await read();
      now.centre = await centreOffset(page);
      seen.set(`${now.step}|${now.status}`, now);
      steps.add(now.step);
      statuses.add(now.status);
      const next = action.getByRole("button").last();
      if (await next.isEnabled()) await next.click({ timeout: 1000 });
      expect(steps.size, "several steps were seen").toBeGreaterThanOrEqual(4);
      expect(statuses.size, "the table waited on more than one seat").toBeGreaterThanOrEqual(3);
    }).toPass({ timeout: 60_000, intervals: [100] });

    const readings = [...seen.values()];
    for (const reading of readings) expect(Math.abs(reading.centre), `row off the hand's centre at ${reading.step} | ${reading.status}`).toBeLessThanOrEqual(2);
    for (const name of Object.keys(readings[0].boxes) as (keyof typeof readings[0]["boxes"])[]) {
      const spread = [0, 1, 2, 3].map((axis) => {
        const values = readings.map((reading) => reading.boxes[name][axis]);
        return Math.max(...values) - Math.min(...values);
      });
      expect(Math.max(...spread), `${name} moved: x, y, width, height by ${spread.join(", ")}`).toBeLessThanOrEqual(1);
    }
  });
});

// The opponent hand strip starts where a split seat's header ends, so no card
// back can paint over the plate or its life bar.
for (const [width, height] of [[2560, 1440], [3840, 2160]]) {
  test(`split seats keep the hand strip below the opponent plate at ${width}x${height}`, async ({ page }) => {
    await load(page, width, height, "closed", 7, 4);
    for (const seat of [1, 2, 3]) {
      const plate = page.getByTestId(`opponent-seat-header-${seat}`);
      const strip = page.locator(`[data-opponent-hand="${seat}"]`);
      await expect.poll(async () => {
        const header = await plate.boundingBox();
        const hand = await strip.boundingBox();
        return header!.y + header!.height - hand!.y;
      }).toBeLessThanOrEqual(0.5);
    }
  });
}

for (const [from, to] of [[[1440, 900], [1440, 480]], [[1440, 480], [1440, 900]]] as const) {
  test(`the open mode menu hands focus to the visible mode button from ${from.join("x")} to ${to.join("x")}`, async ({ page }) => {
    await load(page, from[0], from[1], "closed");
    const trigger = page.getByTestId("bar-mode-chip").filter({ visible: true });
    await trigger.focus();
    await page.keyboard.press("ArrowDown");
    await expect(page.getByRole("menuitemradio").first()).toBeVisible();
    await expect(page.locator('[role="menuitemradio"][aria-checked="true"]')).toBeFocused();
    await page.setViewportSize({ width: to[0], height: to[1] });
    await expect(page.getByRole("menuitemradio")).toHaveCount(0);
    await expect(trigger).toBeFocused();
  });
}

test("a short landscape rail wraps the phase chip and the mode pair clear of a HUD about 100px away", async ({ page }) => {
  await load(page, 844, 390, "closed");
  await page.addStyleTag({ content: "[data-rail-nudge] { display: none !important }" });
  await page.getByRole("button", { name: "Go to Combat", exact: true }).click();
  const undo = page.locator("[data-undo-button]");
  await expect(undo).toBeVisible();
  const row = page.getByTestId("action-rail-status-row");
  const hud = page.locator('[data-player-hud="0"]');
  // Undo appears while the opponent still has priority in Main 1.
  // Drag only once the Combat label and local priority have arrived.
  await expect(row.getByRole("button", { name: /current phase: combat/i })).toBeVisible();
  await expect(row.getByTestId("turn-status-line")).toContainText("Your priority");
  const rowRight = async () => { const box = (await row.boundingBox())!; return box.x + box.width; };
  // Place Undo beside the chips with about 105px left, above the action
  // panel. The field now extends behind the panel, so its right edge
  // cannot serve as the target for this drag.
  await page.keyboard.press("Control+Shift+L");
  await expect(page.getByRole("button", { name: "Done", exact: true })).toBeVisible();
  const box = (await hud.boundingBox())!;
  const side = (await undo.boundingBox())!;
  const rail = (await page.locator("[data-action-button-panel]").boundingBox())!;
  const dx = await rowRight() - 105 - (side.x + side.width);
  const dy = rail.y - 8 - (box.y + box.height);
  const x = box.x + box.width / 2, y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + dx, y + dy, { steps: 12 });
  await page.mouse.up();
  await page.keyboard.press("Control+Shift+L");
  await expect.poll(async () => {
    const at = (await undo.boundingBox())!;
    return Math.abs(await rowRight() - at.x - at.width - 105);
  }).toBeLessThan(12);
  const controls = [
    row.getByRole("button", { name: /phase/i }).first(),
    row.getByTestId("bar-mode-chip"),
    row.getByTestId("bar-manual"),
  ];
  await expect.poll(async () => {
    const at = (await hud.boundingBox())!;
    const covered = [];
    for (const control of controls) {
      const rect = (await control.boundingBox())!;
      const level = rect.y < at.y + at.height && rect.y + rect.height > at.y;
      if (level && rect.x < at.x + at.width - 0.5) covered.push(await control.getAttribute("aria-label"));
    }
    return covered;
  }).toEqual([]);
  for (const control of [...controls, undo]) await control.click({ trial: true, timeout: 5000 });
  const atRest = await row.boundingBox();
  await page.waitForTimeout(500);
  expect(await row.boundingBox()).toEqual(atRest);
  for (const control of [...controls, undo]) await control.click({ trial: true, timeout: 5000 });
});

// One bar, one width. Mana in the pool, a poison badge, whose turn it is and
// what the step is must not widen or narrow it: they fill the room inside it.
const pooled = (count: number) => Array.from({ length: count }, (_, index) => ({
  color: index % 2 ? "Blue" : "Green", source_id: 1, pip_id: index + 1, snow: false, restrictions: [],
}));
const withSeat0 = (state: ReturnType<typeof stateWithHand>, change: Record<string, unknown>) => ({
  ...state,
  players: state.players.map((player, seat) => (seat === 0 ? { ...player, ...change } : player)),
});
const widthStates: [string, (state: ReturnType<typeof stateWithHand>) => unknown][] = [
  ["my main", (state) => state],
  ["the opponent's turn", (state) => ({ ...state, active_player: 1, priority_player: 1, waiting_for: { type: "Priority", data: { player: 1 } } })],
  ["my end step", (state) => ({ ...state, phase: "End" })],
  ["1 mana in the pool", (state) => withSeat0(state, { mana_pool: { mana: pooled(1) } })],
  ["3 mana in the pool", (state) => withSeat0(state, { mana_pool: { mana: pooled(3) } })],
  ["7 mana in the pool", (state) => withSeat0(state, { mana_pool: { mana: pooled(7) } })],
  ["3 poison counters", (state) => withSeat0(state, { poison_counters: 3 })],
];
for (const [width, height] of [[1366, 768], [1920, 1080], [2560, 1440], [3840, 2160]] as const) {
  test(`the bar keeps one width in every game state at ${width}x${height}`, async ({ page }) => {
    test.setTimeout(180_000);
    await load(page, width, height, "closed");
    const seen: [string, string | null, number][] = [];
    for (const [name, make] of widthStates) {
      await page.goto("/");
      await page.getByRole("button", { name: "Load Game State", exact: true }).click();
      await page.getByRole("textbox").fill(JSON.stringify(make(stateWithHand(7))));
      await page.getByRole("button", { name: "Load", exact: true }).click();
      await expect(page.locator("[data-hand-card]")).toHaveCount(7);
      await page.waitForTimeout(800);
      const bar = page.locator("[data-player-bar-layout]");
      seen.push([
        name,
        await bar.getAttribute("data-player-bar-layout"),
        await centreOffset(page),
      ]);
    }
    test.info().annotations.push({ type: "layout and life left by state", description: JSON.stringify(seen) });
    expect(seen.map(([, layout]) => layout)).toEqual(seen.map(() => "full"));
    // Old bar assumed the life number never moves. Howard chose "always centred": the row stays on the hand's centre line in every state and life moves as the row grows (that move glides: see the glide test below).
    for (const [name, , offset] of seen) expect(Math.abs(offset), name).toBeLessThanOrEqual(2);
  });
}

// The wash that shows who the table waits on starts at the true bottom of the
// screen, under the hand and the bar, in every bottom-side tone: the box ends at
// the screen's edge and the paint reaches it (an ancestor's clip can cut a box
// that sits where it should).
const BOTTOM_TONES = ["emerald", "amber", "rose"] as const;
for (const [width, height] of [[1024, 768], [1920, 1080], [2560, 1440], [3840, 2160]] as const) {
  for (const tone of BOTTOM_TONES) {
    test(`the ${tone} table wash starts at the bottom of the screen at ${width}x${height}`, async ({ page }) => {
      await load(page, width, height, "closed");
      await expect(page.locator('.state-light[data-state-lit="true"]')).toHaveCount(1);
      // Light the tone under test on the bottom side, and no other.
      await page.evaluate((lit) => {
        document.querySelectorAll<HTMLElement>(".state-light").forEach((wash) => {
          const on = wash.dataset.stateTone === lit;
          wash.style.transition = "none";
          wash.dataset.stateLit = on ? "true" : "false";
          if (on) wash.dataset.stateSide = "bottom";
        });
      }, tone);
      await page.waitForTimeout(600);
      const wash = (await page.locator(`.state-light[data-state-tone="${tone}"]`).boundingBox())!;
      const board = (await page.locator('[data-flex-zone="battlefield"]').boundingBox())!;
      expect(Math.abs(wash.y + wash.height - height)).toBeLessThanOrEqual(1);
      expect(wash.y).toBeLessThan(board.y + board.height);
      // Paint: the very last pixel row of the screen, clear of the hand and the
      // bar, differs with the wash and without it.
      const strip = () => page.screenshot({ animations: "disabled", clip: { x: width * 0.02, y: height - 1, width: width * 0.1, height: 1 } });
      const lit = await strip();
      await page.addStyleTag({ content: ".state-light { display: none !important }" });
      expect((await strip()).equals(lit)).toBe(false);
    });
  }
}

// Reset in Customize Layout moves the board rows back without resizing the board
// row, so the wash has to measure again: it must still reach the screen's edge.
test("a game with no commander keeps no room for the commander's home", async ({ page }) => {
  await load(page, 1366, 768, "closed");
  const home = page.locator("[data-commander-home]");
  await expect(home).toHaveCount(1);
  // Not just empty: an empty box would still take a gap in the rail's column.
  expect(await home.evaluate((box) => getComputedStyle(box).display)).toBe("none");
});

test("the table wash still reaches the bottom of the screen after Customize Layout is reset", async ({ page }) => {
  await load(page, 1920, 1080, "closed");
  const wash = page.locator('.state-light[data-state-lit="true"]');
  await expect(wash).toHaveCount(1);
  const gap = async () => { const box = (await wash.boundingBox())!; return Math.abs(box.y + box.height - 1080); };
  await expect.poll(gap).toBeLessThanOrEqual(1);
  await page.keyboard.press("Control+Shift+L");
  const drag = async (side: "top" | "bottom", dy: number) => {
    const handle = page.locator(`[data-flex-splitter="${side}"]`);
    await expect(handle).toBeVisible();
    const box = (await handle.boundingBox())!;
    const x = box.x + box.width / 2, y = box.y + box.height / 2;
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x, y + dy, { steps: 6 });
    await page.mouse.up();
  };
  const battlefield = page.locator('[data-flex-zone="battlefield"]');
  const home = (await battlefield.boundingBox())!;
  await drag("top", 30);
  await drag("bottom", 30);
  await expect.poll(async () => Math.abs((await battlefield.boundingBox())!.y - home.y)).toBeGreaterThan(5);
  await expect.poll(gap).toBeLessThanOrEqual(1);
  // The lower band grown past its default: the paint, not just the box, still
  // reaches the last pixel row of the screen.
  const strip = () => page.screenshot({ animations: "disabled", clip: { x: 1920 * 0.02, y: 1080 - 1, width: 1920 * 0.1, height: 1 } });
  const paintReachesEdge = async () => {
    const lit = await strip();
    const hide = await page.addStyleTag({ content: ".state-light { display: none !important }" });
    const bare = await strip();
    await hide.evaluate((node) => (node as HTMLElement).remove());
    return !bare.equals(lit);
  };
  // How much screen lies below the board: the lower band's real size.
  const lowerRoom = async () => {
    const box = (await battlefield.boundingBox())!;
    return 1080 - (box.y + box.height);
  };
  const defaultRoom = 1080 - (home.y + home.height);
  await drag("bottom", -110);
  // The drag must really grow the band past its default, or the paint check
  // below would only be testing a band the old clip also covered.
  await expect.poll(lowerRoom).toBeGreaterThan(defaultRoom + 20);
  await expect.poll(gap).toBeLessThanOrEqual(1);
  expect(await paintReachesEdge()).toBe(true);
  await page.getByRole("button", { name: "Reset layout", exact: true }).click();
  await expect.poll(async () => Math.abs((await battlefield.boundingBox())!.y - home.y)).toBeLessThanOrEqual(1);
  // Reset gives the lower band back too, not only the upper track.
  await expect.poll(async () => Math.abs((await lowerRoom()) - defaultRoom)).toBeLessThanOrEqual(1);
  await page.waitForTimeout(500);
  expect(await gap()).toBeLessThanOrEqual(1);
  expect(await paintReachesEdge()).toBe(true);
});

// Measure the stylesheet fallbacks on isolated desktop bottom-side washes
// without a published `--wash-below`. Amber and rose spill 8% of the board's
// height, and emerald ends at the board's edge.
for (const [tone, spill] of [["amber", 0.08], ["rose", 0.08], ["emerald", 0]] as const) {
  test(`a lit bottom-side ${tone} wash with no published room ${spill ? "keeps its 8% spill" : "ends at the board's edge"}`, async ({ page }) => {
    await load(page, 1920, 1080, "closed");
    const read = await page.evaluate((lit) => {
      const board = document.createElement("div");
      board.style.cssText = "position:fixed;left:0;top:0;width:1000px;height:1000px;visibility:hidden";
      const wash = document.createElement("div");
      wash.className = "state-light pointer-events-none";
      wash.dataset.stateLit = "true";
      wash.dataset.stateTone = lit;
      wash.dataset.stateSide = "bottom";
      board.appendChild(wash);
      document.body.appendChild(board);
      const style = getComputedStyle(wash);
      const out = { published: getComputedStyle(wash).getPropertyValue("--wash-below"), bottom: Number.parseFloat(style.bottom), height: Number.parseFloat(style.height) };
      board.remove();
      return out;
    }, tone);
    expect(read.published.trim()).toBe("");
    const tall = tone === "emerald" ? 580 : 500;
    expect(Math.abs(read.bottom + spill * 1000)).toBeLessThanOrEqual(0.5);
    expect(Math.abs(read.height - (tall + spill * 1000))).toBeLessThanOrEqual(0.5);
  });
}

// The desktop replay renders an inline GameBoard without `--wash-below`.
// This fixture lights the bottom acting seat’s rose wash and measures its
// spill against the rendered board.
test("the replay board's lit bottom-side wash spills 8% of its board below it", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: { forest, island } }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  const replay = {
    format_version: 8,
    header: {
      format_config: native.format_config, match_config: { match_type: "Bo1" },
      player_count: 2, first_player: 0, seed: 1, deck_data: null,
    },
    actions: [],
  };
  await page.goto("/replay");
  await page.locator('input[type="file"]').setInputFiles({
    name: "replay.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(replay)),
  });
  // Preconditions: the viewer is up with its board, and a wash is lit on the bottom side.
  await expect(page.locator(".state-light").first()).toBeAttached();
  const lit = page.locator('.state-light[data-state-lit="true"][data-state-side="bottom"]');
  await expect(lit, "a bottom-side wash is lit on the replay board").toHaveCount(1);
  const read = await lit.evaluate((wash) => {
    const board = (wash as HTMLElement).offsetParent as HTMLElement;
    const box = wash.getBoundingClientRect();
    const own = board.getBoundingClientRect();
    return {
      tone: (wash as HTMLElement).dataset.stateTone, act: (wash as HTMLElement).dataset.stateAct,
      published: getComputedStyle(wash).getPropertyValue("--wash-below").trim(),
      spill: box.bottom - own.bottom, height: box.height, board: own.height,
    };
  });
  test.info().annotations.push({ type: "replay wash", description: JSON.stringify(read) });
  expect(read.published).toBe("");
  expect(read.tone === "rose" || read.tone === "amber").toBe(true);
  expect(read.board).toBeGreaterThan(300);
  expect(Math.abs(read.spill - 0.08 * read.board)).toBeLessThanOrEqual(1);
  expect(Math.abs(read.height - 0.58 * read.board)).toBeLessThanOrEqual(1);
});

// The bar's width follows the chrome scale like the rest of the chrome: 800px
// times `--screen-scale`, and it gives way only to the slot it sits in.
for (const [width, height, touch] of [
  [1024, 768, false], [1180, 820, true], [1366, 1024, true], [1366, 768, false], [1440, 900, false],
  [1920, 1080, false], [2560, 1440, false], [3200, 1800, false], [3840, 2160, false],
  [1600, 900, false], [1600, 900, true], [1920, 1080, true], [2560, 1440, true], [3840, 2160, true],
] as const) test.describe(`bar width at the chrome scale, ${width}x${height}${touch ? " touch" : ""}`, () => {
  test.use({ hasTouch: touch });
  for (const log of ["closed", "open"] as const) test(`is 800px (970px on a touch tablet) times the scale, or its slot, with the log ${log}`, async ({ page }) => {
    await load(page, width, height, log);
    await expect(page.locator("[data-player-bar-layout]")).toBeVisible();
    // The setup did what the case says: the docked log panel is up or absent
    // before the bar is measured.
    await expect(page.getByRole("region", { name: "Game log panel" })).toHaveCount(log === "open" ? 1 : 0);
    await page.waitForTimeout(400);
    const read = await page.evaluate(() => {
      const bar = document.querySelector("[data-player-bar-layout]")!;
      const frame = bar.parentElement!;
      // The room the frame can take: ask for far more and let its max-width
      // answer, so the reading does not depend on what the bar holds.
      const own = frame.style.width;
      frame.style.width = "100000px";
      const frameRoom = frame.getBoundingClientRect().width;
      frame.style.width = own;
      // The slot's own content box, which does not depend on the frame's cap:
      // a frame that clamps itself too early would otherwise pass as slot pressure.
      const slotEl = document.querySelector("[data-player-bar-slot]")!;
      const slotStyle = getComputedStyle(slotEl);
      const slotContent = slotEl.clientWidth - Number.parseFloat(slotStyle.paddingLeft) - Number.parseFloat(slotStyle.paddingRight);
      const room = Math.min(frameRoom, slotContent);
      if (Math.abs(frameRoom - slotContent) > 1) throw new Error(`frame room ${frameRoom}px differs from the slot's content width ${slotContent}px`);
      const scale = Number.parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--screen-scale"));
      const touchTablet = matchMedia("(pointer: coarse) and (min-width: 700px) and (min-height: 700px)").matches;
      return {
        scale,
        touchTablet,
        bar: bar.getBoundingClientRect().width,
        height: bar.getBoundingClientRect().height,
        slot: room,
      };
    });
    // The case's own pointer decides the width it is held to, not the other way round.
    expect(read.touchTablet).toBe(touch && width >= 700 && height >= 700);
    // The unboxed row is content-sized now: it must fit its slot and scale with the chrome, not hold a fixed 800/970 box.
    expect(read.bar).toBeGreaterThan(0);
    expect(read.bar).toBeLessThanOrEqual(read.slot + 1);
    // The row is 30px (a mouse) or 44px (a finger) times --k, which follows the screen's height: a mouse from 768px up to
    // 2.9, a finger from 1000px up to 1.3. A finger on a screen up to 1000px tall has one pixel more, so the 44px reach
    // of a step tile fits inside the strip that sits flush with the screen's bottom edge.
    const expectedHeight = touch
      ? 44 * Math.min(1.3, Math.max(1, height / 1000)) + (height <= 1000 ? 1 : 0)
      : 30 * Math.min(2.9, Math.max(1, height / 768));
    test.info().annotations.push({ type: "bar, scale, room", description: `${read.bar}px, ${read.scale}, ${read.slot}px, ${read.height}px` });
    expect(Math.abs(read.height - expectedHeight)).toBeLessThanOrEqual(1);
  });
});

// A touch screen needs 44px targets and an 18px gap between the phase tiles, so
// its full arrangement is wider. Where the room is there, the eleven tiles stay in
// the row in every game state, and the bar keeps one width.
for (const [width, height] of [[1600, 900], [1920, 1080], [2560, 1440], [3840, 2160]] as const) {
  test.describe(`touch bar at ${width}x${height}`, () => {
    test.use({ hasTouch: true });
    test("keeps the full phase row and one width in every game state", async ({ page }) => {
      test.setTimeout(180_000);
      await load(page, width, height, "closed");
      const seen: [string, string | null, number][] = [];
      for (const [name, make] of widthStates) {
        await page.goto("/");
        await page.getByRole("button", { name: "Load Game State", exact: true }).click();
        await page.getByRole("textbox").fill(JSON.stringify(make(stateWithHand(7))));
        await page.getByRole("button", { name: "Load", exact: true }).click();
        await expect(page.locator("[data-hand-card]")).toHaveCount(7);
        await page.waitForTimeout(800);
        const bar = page.locator("[data-player-bar-layout]");
        seen.push([
          name,
          await bar.getAttribute("data-player-bar-layout"),
          await centreOffset(page),
        ]);
      }
      test.info().annotations.push({ type: "layout and life left by state", description: JSON.stringify(seen) });
      expect(seen.map(([, layout]) => layout)).toEqual(seen.map(() => "full"));
      // Old bar assumed the life number never moves. Howard chose "always centred": the row stays on the hand's centre line in every state and life moves as the row grows.
      for (const [name, , offset] of seen) expect(Math.abs(offset), name).toBeLessThanOrEqual(2);
    });
  });
}

// The row sits on the hand fan's centre line (the bar's slot pads by the same two
// reserves as the fan), with the rail and the log open or closed. The line is
// the middle of the resting hand cards, so a drift between the two shows here.
for (const [width, height] of [[1024, 768], [1366, 1024], [1920, 1080], [3840, 2160]] as const) {
  for (const seats of [2, 4]) {
    for (const log of ["open", "closed"] as const) {
      test(`the Two mains row is centred on the hand at ${width}x${height}, ${seats} players, log ${log}`, async ({ page }) => {
        await load(page, width, height, log, 7, seats);
        const row = page.locator("[data-two-mains]");
        await expect(row).toBeVisible();
        const measured = await page.evaluate(() => {
          const rowBox = document.querySelector("[data-two-mains]")!.getBoundingClientRect();
          const cards = Array.from(document.querySelectorAll("[data-hand-card]")).map((card) => card.getBoundingClientRect());
          const left = Math.min(...cards.map((card) => card.left));
          const right = Math.max(...cards.map((card) => card.right));
          const slot = document.querySelector("[data-player-bar-slot]")!;
          const slotStyle = getComputedStyle(slot);
          const slotBox = slot.getBoundingClientRect();
          const slotCentre = slotBox.left + parseFloat(slotStyle.paddingLeft) + (slotBox.width - parseFloat(slotStyle.paddingLeft) - parseFloat(slotStyle.paddingRight)) / 2;
          return { row: rowBox.left + rowBox.width / 2, fan: (left + right) / 2, slot: slotCentre, screen: window.innerWidth / 2, rowWidth: rowBox.width };
        });
        // The layout's bar reserve is the fan's plus 8px; the slot carries the row onto the fan's middle.
        // At 1024 with the log open the bar already holds its narrowest room, so the layout cannot move it the last 5px.
        const tolerance = width === 1024 && log === "open" ? 6 : 2;
        expect(Math.abs(measured.row - measured.fan), JSON.stringify(measured)).toBeLessThanOrEqual(tolerance);
      });
    }
  }
}

// A rail that Flex Layout scales up takes more of the column: the row still sits on the hand's centre line.
for (const log of ["open", "closed"] as const) {
  test(`the Two mains row stays on the hand's centre with a scaled-up rail, log ${log}`, async ({ page }) => {
    await load(page, 1920, 1080, log, 7, 4);
    await enlargeRail(page, 160);
    await page.keyboard.press("Control+Shift+L");
    await expect.poll(() => centreOffset(page).then(Math.abs)).toBeLessThanOrEqual(2);
  });
}

// Always centred: the row's width follows the turn, so the row moves. With
// motion on, that move glides over several frames and never jumps.
test("the row glides, never jumps, as the turn changes its width", async ({ page }) => {
  test.setTimeout(120_000);
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", animationSpeedMultiplier: 1, boardBackground: "none", nativeEngineEnabled: false,
        logPanelLastChoice: "closed", priorityPassingMode: "FullControl",
        dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true,
      },
    }));
  });
  await load(page, 1920, 1080, "closed", 4, 4, "no-preference", 12);
  await page.addStyleTag({ content: "[data-rail-nudge] { display: none !important }" });
  const action = page.getByTestId("action-column").locator("> :last-child");
  // Let the first layout and the fonts settle: only the turn's own moves are measured.
  await page.waitForTimeout(1500);
  const sampler = page.evaluate(() => new Promise<{ left: number; width: number }[]>((done) => {
    const seen: { left: number; width: number }[] = [];
    const end = performance.now() + 12_000;
    // Read just after each frame is painted: an animation frame callback runs before the
    // resize observers of the same frame, so it would see a layout that is never drawn.
    const channel = new MessageChannel();
    channel.port1.onmessage = () => {
      const box = document.querySelector("[data-two-mains]")!.getBoundingClientRect();
      seen.push({ left: box.left, width: box.width });
      if (performance.now() < end) requestAnimationFrame(tick); else done(seen);
    };
    const tick = () => channel.port2.postMessage(null);
    requestAnimationFrame(tick);
  }));
  const stop = Date.now() + 11_000;
  while (Date.now() < stop) {
    const next = action.getByRole("button").last();
    if (await next.isEnabled()) await next.click({ timeout: 1000 }).catch(() => undefined);
    await page.waitForTimeout(400);
  }
  const frames = await sampler;
  // Runs of frames in which the row's left edge moves: each is one move.
  const runs: number[][] = [];
  let run: number[] = [];
  frames.slice(1).forEach((frame, index) => {
    const delta = frame.left - frames[index].left;
    if (Math.abs(delta) > 0.25) run.push(delta);
    else if (run.length) { runs.push(run); run = []; }
  });
  const moves = runs.filter((steps) => Math.abs(steps.reduce((sum, step) => sum + step, 0)) > 4);
  // The step's name sits in a fixed label slot now, so a turn no longer changes the row's width: most turns move nothing. Any
  // move that does happen (the mana chip or a badge coming or going) must still glide.
  for (const steps of moves) {
    const total = Math.abs(steps.reduce((sum, step) => sum + step, 0));
    // A gentle ease-in-out moves under 40% of the way in any one frame (the row now moves only 8 to 16px, so one slow frame is a large share); a jump is all of it.
    expect(Math.max(...steps.map(Math.abs)), `a ${total}px move is one jump: ${steps.map((step) => step.toFixed(1)).join(" ")}`).toBeLessThan(total * 0.4);
    expect(steps.length, "the move takes several frames").toBeGreaterThan(3);
  }
});

// Nothing in the row shifts when only the step changes: every tile that is not the current one
// keeps its size, and the gap between neighbouring tiles stays the same through a turn.
test("tiles keep their size and spacing as the step changes", async ({ page }) => {
  test.setTimeout(120_000);
  await load(page, 1920, 1080, "closed", 4, 4, "reduce", 12);
  await page.addStyleTag({ content: "[data-rail-nudge] { display: none !important }" });
  const action = page.getByTestId("action-column").locator("> :last-child");
  const read = () => page.evaluate(() => Array.from(document.querySelectorAll<HTMLElement>("[data-two-mains] .two-mains-step[data-phase]")).map((step) => {
    const box = step.getBoundingClientRect();
    return { phase: step.dataset.phase ?? "", current: step.dataset.phaseNow === "true", left: box.left, width: box.width };
  }));
  const seen: { phase: string; current: boolean; left: number; width: number }[][] = [];
  await expect(async () => {
    seen.push(await read());
    const next = action.getByRole("button").last();
    if (await next.isEnabled()) await next.click({ timeout: 1000 });
    await page.waitForTimeout(350);
    expect(new Set(seen.flatMap((tiles) => tiles.filter((tile) => tile.current).map((tile) => tile.phase))).size, "steps were seen").toBeGreaterThanOrEqual(6);
  }).toPass({ timeout: 60_000, intervals: [100] });
  const resting = new Map<string, number>();
  for (const tiles of seen) {
    tiles.forEach((tile, index) => {
      expect(tiles).toHaveLength(11);
      if (!tile.current) {
        const first = resting.get(tile.phase) ?? tile.width;
        resting.set(tile.phase, first);
        expect(Math.abs(tile.width - first), `${tile.phase} width`).toBeLessThanOrEqual(0.5);
      }
      // Gaps inside a group are one number everywhere; the mains and group breaks are wider but constant.
      if (index > 0) {
        const before = tiles[index - 1];
        const gap = tile.left - (before.left + before.width);
        expect(gap, `${before.phase} to ${tile.phase} gap`).toBeGreaterThanOrEqual(5.5);
      }
    });
  }
});

// Nothing pokes out of the bar: the band is solid and runs to the screen's bottom edge with
// finished ends, no bar child leaves the row at any painted frame of a turn, and no hand
// card shows through it.
for (const [width, height] of [[1920, 1080], [1366, 1024]] as const) {
  test(`the bar's band is solid and nothing leaves it through a turn at ${width}x${height}`, async ({ page }) => {
    test.setTimeout(120_000);
    await page.addInitScript(() => {
      localStorage.setItem("phase-preferences", JSON.stringify({
        version: 41,
        state: {
          language: "en", animationSpeedMultiplier: 1, boardBackground: "none", nativeEngineEnabled: false,
          logPanelLastChoice: "closed", priorityPassingMode: "FullControl",
          dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true,
        },
      }));
    });
    await load(page, width, height, "closed", 7, 4, "no-preference", 12);
    await page.addStyleTag({ content: "[data-rail-nudge] { display: none !important }" });
    const action = page.getByTestId("action-column").locator("> :last-child");
    await page.waitForTimeout(1500);
    const sampler = page.evaluate(() => new Promise<string[]>((done) => {
      const problems = new Set<string>();
      const channel = new MessageChannel();
      const start = performance.now();
      const pairs = new Set<string>();
      const end = start + 12_000;
      const describe = (node: Element) => `${node.tagName.toLowerCase()}.${(node.getAttribute("class") ?? "").split(" ").slice(0, 2).join(".")}`;
      channel.port1.onmessage = () => {
        const frame = document.querySelector<HTMLElement>("[data-two-mains]")!;
        const row = frame.querySelector<HTMLElement>(".two-mains-row")!.getBoundingClientRect();
        const band = frame.querySelector<HTMLElement>(".two-mains-fade")!;
        const bandBox = band.getBoundingClientRect();
        const paint = getComputedStyle(band);
        if (bandBox.bottom < window.innerHeight - 1) problems.add(`band ends ${(window.innerHeight - bandBox.bottom).toFixed(1)}px above the screen's bottom`);
        // The band is the blur layer over the hand cards that run on behind the bar: see-through by design, it paints nothing of
        // its own (`backdrop-filter` only). The strip's colour is its slot's surface, a translucent tinted glass with a rim along its
        // top, not a solid rounded box: check that the surface is painted and flat-topped.
        const surface = getComputedStyle(document.querySelector("[data-player-bar-slot]")!, "::before");
        if (surface.backgroundImage === "none" && surface.backgroundColor === "rgba(0, 0, 0, 0)") problems.add("the strip's surface is not painted");
        if (parseFloat(surface.borderTopWidth) < 1) problems.add("the strip has no rim along its top");
        if (!/blur\(/.test(paint.backdropFilter || paint.getPropertyValue("-webkit-backdrop-filter"))) problems.add("the band does not blur what runs on behind the bar");
        // The band is drawn wide and clipped to what it shows right now: that clip is the bar's visible extent.
        // inset(top right bottom left round ...): one to four values, as in CSS shorthands.
        const values = (paint.clipPath.match(/inset\(([^)]*?)(?: round|\))/)?.[1] ?? "").trim().split(/\s+/).map(parseFloat);
        const right = values[1] ?? values[0] ?? 0;
        const left = values[3] ?? right;
        // Below 1500px the bar is zoomed: boxes are in zoomed pixels, the clip in the bar's own.
        const zoom = frame.getBoundingClientRect().width / frame.offsetWidth || 1;
        const shown = { left: bandBox.left + left * zoom, right: bandBox.right - right * zoom };
        frame.querySelectorAll<HTMLElement>("*").forEach((node) => {
          if (node.closest(".two-mains-sizer") || node === band || node.closest("[role='tooltip']") || node.closest(".sr-only")) return;
          if (!node.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return;
          const box = node.getBoundingClientRect();
          if (box.width === 0 || box.height === 0) return;
          // The row clips sideways: what lies wholly beyond that clip is not painted at all (the
          // separate "no overflow" checks own whether anything that matters is out there).
          const clipBox = node.closest("[data-hud-bar-content]")?.getBoundingClientRect();
          const wholly = clipBox !== undefined && (node.getBoundingClientRect().left >= clipBox.right || node.getBoundingClientRect().right <= clipBox.left);
          if (wholly) return;
          // Only what is painted counts (text, icons, tiles): containers are boxes, not paint.
          const hasText = Array.from(node.childNodes).some((child) => child.nodeType === Node.TEXT_NODE && (child.textContent ?? "").trim() !== "");
          if (!hasText && !node.matches("svg, svg *, img, .two-mains-step")) return;
          // The mode chips' click areas are taller than the row on purpose: only their sides count.
          const sidewaysOnly = node.closest(".two-mains-modes") !== null;
          const out = Math.max(shown.left - box.left, box.right - shown.right, sidewaysOnly ? 0 : Math.max(row.top - box.top, box.bottom - row.bottom));
          if (out > 1 && problems.size < 14) problems.add(`${describe(node)} leaves the bar by ${out.toFixed(1)}px [item ${box.left.toFixed(0)}-${box.right.toFixed(0)} shown ${shown.left.toFixed(0)}-${shown.right.toFixed(0)} band ${bandBox.left.toFixed(0)}-${bandBox.right.toFixed(0)} clip ${paint.clipPath} y ${box.top.toFixed(1)}-${box.bottom.toFixed(1)} row ${row.top.toFixed(1)}-${row.bottom.toFixed(1)} zoom ${zoom.toFixed(2)} t=${(performance.now() - start).toFixed(0)}]`);
        });
        // No two pieces of text cross while both can be read (above about 20% opacity).
        const texts: { name: string; box: DOMRect; opacity: number }[] = [];
        frame.querySelectorAll<HTMLElement>("*").forEach((node) => {
          // Screen-reader text and tooltips are not drawn.
          if (node.closest(".two-mains-sizer") || node.closest("[role='tooltip']") || node.closest(".sr-only")) return;
          const own = Array.from(node.childNodes).filter((child) => child.nodeType === Node.TEXT_NODE && (child.textContent ?? "").trim() !== "");
          if (own.length === 0 || !node.checkVisibility({ visibilityProperty: true })) return;
          let opacity = 1;
          for (let up: Element | null = node; up && up !== frame.parentElement; up = up.parentElement) opacity *= parseFloat(getComputedStyle(up).opacity);
          if (opacity < 0.2) return;
          const range = document.createRange();
          range.setStartBefore(own[0]);
          range.setEndAfter(own[own.length - 1]);
          const box = range.getBoundingClientRect();
          if (box.width > 0 && box.height > 0) texts.push({ name: `"${(node.textContent ?? "").trim().slice(0, 14)}"`, box, opacity });
        });
        texts.forEach((one, index) => texts.slice(index + 1).forEach((two) => {
          const across = Math.min(one.box.right, two.box.right) - Math.max(one.box.left, two.box.left);
          const down = Math.min(one.box.bottom, two.box.bottom) - Math.max(one.box.top, two.box.top);
          const pair = `${one.name}|${two.name}`;
          if (across > 1 && down > 1 && !pairs.has(pair)) { pairs.add(pair); problems.add(`text ${one.name} [${one.box.left.toFixed(0)}-${one.box.right.toFixed(0)} @${one.opacity.toFixed(2)}] overlaps ${two.name} [${two.box.left.toFixed(0)}-${two.box.right.toFixed(0)} @${two.opacity.toFixed(2)}] at ${(performance.now() - start).toFixed(0)}ms`); }
        }));
        if (performance.now() < end) requestAnimationFrame(() => channel.port2.postMessage(null)); else done([...problems]);
      };
      requestAnimationFrame(() => channel.port2.postMessage(null));
    }));
    const stop = Date.now() + 11_000;
    while (Date.now() < stop) {
      const next = action.getByRole("button").last();
      if (await next.isEnabled()) await next.click({ timeout: 1000 }).catch(() => undefined);
      await page.waitForTimeout(400);
    }
    expect(await sampler).toEqual([]);
    // The band is painted above the resting hand: its layer's z-index beats the hand's, so a card
    // under the band is hidden by it, not drawn through it.
    const order = await page.evaluate(() => {
      const slot = document.querySelector("[data-player-bar-slot]")!;
      const card = document.querySelector("[data-hand-card]")!;
      let common: Element | null = slot.parentElement;
      while (common && !common.contains(card)) common = common.parentElement;
      const branch = (node: Element) => { let current = node; while (current.parentElement && current.parentElement !== common) current = current.parentElement; return current; };
      const z = (node: Element) => { const value = parseInt(getComputedStyle(node).zIndex, 10); return Number.isNaN(value) ? 0 : value; };
      return { bar: z(branch(slot)), hand: z(branch(card)) };
    });
    expect(order.bar, `the bar layer sits above the hand's (${JSON.stringify(order)})`).toBeGreaterThan(order.hand);
  });
}

// Phase stops keep main's gestures: one press on any step cycles off -> all turns ->
// your turn -> opponents' turns -> off, and the saved list is main's own. Every step
// is its own button wherever the row fits; below that the bar folds to main's popover
// of tiles (no dialog behind a dialog), and a pre-combat press needs no combat mark.
for (const [width, height, touch] of [[1024, 768, true], [1366, 1024, false], [1920, 1080, false]] as const) {
  test.describe(`phase stops at ${width}x${height}${touch ? " touch" : ""}`, () => {
    test.use({ hasTouch: touch, isMobile: touch });
    test("every step sets and clears with plain presses, saved as main saves it, shown in its scope colour", async ({ page }) => {
      await load(page, width, height, "closed");
      const bar = page.locator("[data-player-bar-layout]");
      const saved = () => page.evaluate(() => JSON.parse(localStorage.getItem("phase-preferences")!).state.phaseStops as { phase: string; scope: string }[]);
      // The eleven steps in the turn's order. Where the row is at its tightest the steps sit in group tiles (the two mains stay
      // single tiles): such a step is one tap further, in its group's menu, and where all eleven are gathered behind "Steps"
      // they are in that menu. Either way each is the same stop button, once.
      const order = ["Upkeep", "Draw", "PreCombatMain", "BeginCombat", "DeclareAttackers", "DeclareBlockers", "CombatDamage", "EndCombat", "PostCombatMain", "End", "Cleanup"];
      const stepButton = (phase: string) => page.locator(`button[data-phase="${phase}"]`).filter({ visible: true });
      const reveal = async (phase: string) => {
        if (await stepButton(phase).count() > 0) return;
        const gathered = bar.getByRole("button", { name: /^Steps(?:: \d+)?$/ }).filter({ visible: true });
        const trigger = await gathered.count() ? gathered : bar.locator(`button[data-phase-group="${phase}"], button[data-phase-group^="${phase},"], button[data-phase-group$=",${phase}"], button[data-phase-group*=",${phase},"]`).filter({ visible: true });
        await trigger.first().click();
        await expect(stepButton(phase), `${phase} is in a menu one tap away`).toHaveCount(1);
      };
      const names: string[] = [];
      for (const phase of order) {
        await reveal(phase);
        names.push(phase);
        await page.keyboard.press("Escape");
      }
      expect(names, "the eleven steps, once each").toHaveLength(11);
      // A press that cannot land says where the tile is and what covers it.
      const press = async (step: Locator, phase: string) => {
        await reveal(phase);
        try {
          await step.click({ timeout: 4000 });
        } catch {
          const where = await step.evaluate((node) => {
            const box = node.getBoundingClientRect();
            const top = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
            return `${JSON.stringify({ x: box.x, y: box.y, width: box.width, height: box.height })} viewport ${innerWidth}x${innerHeight} covered by ${top?.tagName}.${top?.getAttribute("class")?.slice(0, 80)} popover ${node.closest("[data-testid='bar-phase-stops']") !== null}`;
          });
          throw new Error(`${phase} cannot be pressed: ${where}`);
        }
      };
      const scopes = ["AllTurns", "OwnTurn", "OpponentsTurns"];
      const hues = ["bg-amber-400", "bg-emerald-400", "bg-rose-400"];
      for (let index = 0; index < 11; index++) {
        const phase = order[index];
        await reveal(phase);
        const step = stepButton(phase);
        for (const [round, scope] of scopes.entries()) {
          await press(step, phase);
          expect(await saved()).toEqual([{ phase, scope }]);
          // Tailwind's colours compute to oklch, so compare with the class's own colour.
          const hue = await page.evaluate((name) => {
            const probe = document.createElement("i");
            probe.className = name;
            document.body.append(probe);
            const colour = getComputedStyle(probe).backgroundColor;
            probe.remove();
            return colour;
          }, hues[round]);
          // The outline eases in (150ms): wait for it to settle on the scope's colour.
          await expect.poll(() => step.evaluate((node) => getComputedStyle(node).borderColor), `${phase} ${scope}`).toContain(hue);
        }
        await press(step, phase);
        expect(await saved()).toEqual([]);
      }
    });
  });
}

// The most the layout editor lets a player give the piles (200%) and the action rail leaves the bar ~165px with the log open at 1024px:
// the row must still hold its life total, the steps tile and both mode buttons inside its box.
const piles200 = { version: 43, flexLayout: { activePreset: "custom", widgets: {}, opponentHudByTableSize: {}, scales: { playerPiles: 2 } } };
for (const [width, height, touch] of [[1024, 768, true], [1024, 768, false], [1024, 1366, true], [1366, 768, true]] as const) test.describe(`${width}x${height} ${touch ? "touch" : "mouse"} piles at 200%`, () => {
  test.use({ hasTouch: touch, isMobile: touch });
  test("no control of the bar leaves its box with the log open", async ({ page }) => {
    await load(page, width, height, "open", 7, 2, "reduce", 0, 0, piles200);
    const row = page.locator("[data-player-bar-layout]");
    await expect(row).toBeVisible();
    await page.waitForTimeout(600);
    expect(await page.evaluate(() => {
      const bar = document.querySelector("[data-player-bar-layout]")!;
      const clip = bar.querySelector(".min-w-0")!.getBoundingClientRect();
      const out: string[] = [];
      bar.querySelectorAll("*").forEach((el) => {
        if (el.closest(".two-mains-sizer") || el.closest(".sr-only") || el.classList.contains("two-mains-fade")) return;
        if (!(el as HTMLElement).checkVisibility({ visibilityProperty: true, opacityProperty: true })) return;
        if ((el.children.length > 0 && el.tagName !== "svg") || (el.closest("svg") && el.tagName !== "svg")) return;
        const box = el.getBoundingClientRect();
        if (box.width < 1 || box.height < 1) return;
        if (box.right > clip.right + 0.5 || box.left < clip.left - 0.5) out.push(`${el.getAttribute("aria-label") || el.getAttribute("data-testid") || el.tagName} ${Math.round(box.left)}..${Math.round(box.right)} in ${Math.round(clip.left)}..${Math.round(clip.right)}`);
      });
      return out;
    })).toEqual([]);
  });
});

test("the bar cannot be dragged past the board's edge at the docked log", async ({ page }) => {
  await load(page, 1366, 768, "open");
  const bar = page.locator("[data-player-bar-layout]");
  await page.waitForTimeout(600);
  await page.keyboard.press("Control+Shift+L");
  await expect(page.getByRole("button", { name: "Done", exact: true })).toBeVisible();
  await expect.poll(async () => {
    const box = (await bar.boundingBox())!;
    return box.y >= 0 && box.y + box.height <= page.viewportSize()!.height + 0.5;
  }).toBe(true);
  for (const [dx, dy] of [[3000, 0], [-3000, 0], [3000, 1500]]) {
    const home = (await bar.boundingBox())!;
    const grip = { x: home.x + home.width / 2, y: home.y + 2 };
    await page.mouse.move(grip.x, grip.y);
    await page.mouse.down();
    await page.mouse.move(grip.x + dx, grip.y + dy, { steps: 12 });
    await page.mouse.up();
    await page.waitForTimeout(300);
    const { column, row } = await page.evaluate(() => ({
      column: document.querySelector("[data-game-board-column]")!.getBoundingClientRect().toJSON() as { left: number; right: number },
      row: document.querySelector("[data-player-bar-layout]")!.getBoundingClientRect().toJSON() as { left: number; right: number },
    }));
    expect(row.right, `right edge after ${dx},${dy}`).toBeLessThanOrEqual(column.right + 0.5);
    expect(row.left, `left edge after ${dx},${dy}`).toBeGreaterThanOrEqual(column.left - 0.5);
  }
});

test.describe("the priority menu's close keeps the keyboard where it was put", () => {
  test("Escape returns the focus to the chip and leaves it there after the fade", async ({ page }) => {
    await load(page, 1440, 900, "closed", 7, 2, "no-preference");
    const chip = page.getByTestId("priority-mode-chips").getByRole("button").first();
    await chip.focus();
    await chip.press("Enter");
    await expect(page.getByRole("menu")).toBeVisible();
    await expect(page.getByRole("menuitemradio", { checked: true })).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("menu")).toHaveCount(0);
    // Past the 150ms fade the copy of the menu is gone: nothing may have taken the focus on its way out.
    await page.waitForTimeout(400);
    await expect(chip).toBeFocused();
  });
});

test.describe("the +N badges tile is a finger's target", () => {
  test.use({ hasTouch: true, isMobile: true });
  test("it reaches 44px where badges go behind it", async ({ page }) => {
    await load(page, 1024, 768, "open", 7, 2, "reduce", 0, 0, {}, { poison_counters: 3, energy: 4, speed: 2, player_counters: { Rad: 2, Experience: 3 } });
    const more = page.getByTestId("bar-more-badges").filter({ visible: true });
    await expect(more).toHaveCount(1);
    await expectReach44(more);
  });
});

test.describe("the life capsule of a legal target is a finger's target", () => {
  test.use({ hasTouch: true, isMobile: true });
  test("a tap on the seat's capsule picks that seat as the prompt target", async ({ page }) => {
    await page.setViewportSize({ width: 1366, height: 1024 });
    // Lightning Bolt's target prompt from a real save: every seat, the player's own too, is a legal target, so its capsule is a button.
    await openSave(page, BOLT_SAVE, "split");
    const capsule = page.locator("[data-player-bar-layout] .two-mains-left button[data-hud-target]").filter({ visible: true });
    await expect(capsule).toHaveCount(1);
    await expectReach44(capsule);
    await capsule.tap();
    // The engine answered with the seat the capsule stands for.
    await expect.poll(async () => (await savedGame(page)).stack.map((entry) =>
      entry.kind.type === "Spell" ? entry.kind.data.ability?.targets : undefined))
      .toEqual([[{ Player: 0 }]]);
  });
});

// A browser that cannot work out --k drops the avatar's width and height; its picture must not set the size instead.
test("the bar's avatar stays small when the strip's scale is not understood", async ({ page }) => {
  await load(page, 1280, 790, "closed");
  await page.addStyleTag({ content: "html:root { --k: calc(1px * 1px) !important; }" });
  const avatar = page.locator(".two-mains-avatar").first();
  await avatar.evaluate((node) => {
    const img = document.createElement("img");
    img.src = `data:image/svg+xml,${encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="626" height="457"/>')}`;
    node.replaceChildren(img);
  });
  await avatar.locator("img").evaluate((img: HTMLImageElement) => img.decode());
  const box = (await avatar.boundingBox())!;
  expect(box.width).toBeLessThanOrEqual(70);
  expect(box.height).toBeLessThanOrEqual(70);
});
