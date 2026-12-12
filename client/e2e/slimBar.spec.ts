// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
/// <reference lib="es2024.promise" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { expectReach44 } from "./hitTargetReach";

// The docked desktop bar against what shares its edge: the game log, the action
// rail and a carried hand card. Loaded through the shipped Load Game State UI.
const envelope = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as {
  data: { state: { players: Record<string, unknown>[] } & Record<string, unknown> };
};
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

function stateWithHand(cards: number, seats = 2, libraryCards = 0) {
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
  return {
    ...native,
    objects, battlefield: [], stack: [], exile: [], command_zone: [], next_object_id: cards + seats * libraryCards + 1,
    players: Array.from({ length: seats }, (_, seat) => ({ ...native.players[0], id: seat, hand: seat === 0 ? ids : [], library: libraries[seat], graveyard: [] })),
    seat_order: Array.from({ length: seats }, (_, seat) => seat),
    format_config: seats === 2 ? native.format_config : { ...(native.format_config as object), format: "FreeForAll", min_players: 2, max_players: seats },
    phase: "PreCombatMain", active_player: 0, priority_player: 0,
    waiting_for: { type: "Priority", data: { player: 0 } },
  };
}


async function load(page: Page, width: number, height: number, log: "open" | "closed", cards = 7, seats = 2, motion: "reduce" | "no-preference" = "reduce", libraryCards = 0, previewDelayMs = 0, state?: unknown) {
  await page.setViewportSize({ width, height });
  await page.emulateMedia({ reducedMotion: motion });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: { forest, island } }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ logPanelLastChoice, cardPreviewHoverDelayMs }) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", animationSpeedMultiplier: 0, boardBackground: "none", nativeEngineEnabled: false,
        logPanelLastChoice, priorityPassingMode: "FullControl",
        cardPreviewHoverDelayMs,
        dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true,
      },
    }));
  }, { logPanelLastChoice: log, cardPreviewHoverDelayMs: previewDelayMs });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state ?? stateWithHand(cards, seats, libraryCards)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.locator("[data-hand-card]")).toHaveCount(cards);
}

/** The hand as loaded, with no land drop left: every hand land is still
 *  hoverable but no longer playable, so its fan glow can only be the click's
 *  selection ring. */
function stateWithLandsSpent(cards = 7, seats = 2) {
  const state = stateWithHand(cards, seats);
  // Outside team-based formats the engine's allowance reads the shared counter;
  // the per-player counter rides along for the team-turn topology.
  Object.assign(state, { lands_played_this_turn: 1 });
  Object.assign(state.players[0], { lands_played_this_turn: 1 });
  return state;
}

/** A painted point low on hand card `index`, clear of the bar. */
async function lowPointOnHandCard(page: Page, index: number) {
  return page.evaluate((index) => {
    const card = document.querySelectorAll<HTMLElement>("[data-hand-card]")[index];
    const bar = document.querySelector<HTMLElement>("[data-player-bar-layout]");
    if (!card || !bar) return null;
    const bounds = card.getBoundingClientRect();
    const barTop = bar.getBoundingClientRect().top;
    for (let y = Math.min(bounds.bottom, barTop) - 4; y > bounds.top + 8; y -= 4) {
      for (let fx = 0.05; fx <= 0.75; fx += 0.05) {
        const x = bounds.left + bounds.width * fx;
        if (document.elementFromPoint(x, y)?.closest("[data-hand-card]") === card) return { x, y };
      }
    }
    return null;
  }, index);
}

/** Rest the pointer on `at` until the card's hold patch, not its face, owns the
 *  point. Returns the id of the card the patch is portaled into. */
async function restOnHoldPatch(page: Page, at: { x: number; y: number }) {
  await page.mouse.move(at.x, at.y);
  await expect.poll(() => page.evaluate(([x, y]) =>
    document.elementFromPoint(x, y)?.closest("[data-hand-hold-patch]") != null,
  [at.x, at.y] as const), { timeout: 5_000 }).toBe(true);
  const id = await page.evaluate(([x, y]) => {
    const patch = document.elementFromPoint(x, y)?.closest("[data-hand-hold-patch]");
    return patch?.closest("[data-hand-peek]")?.querySelector("[data-hand-card]")?.getAttribute("data-object-id") ?? null;
  }, [at.x, at.y] as const);
  expect(id).not.toBeNull();
  return id!;
}

/** The bar's arrangement over `frames` animation frames, consecutive repeats removed. */
function barLayouts(page: Page, frames = 30) {
  return page.evaluate((frames) => new Promise<string[]>((done) => {
    const seen: string[] = [];
    let count = 0;
    const tick = () => {
      const value = document.querySelector("[data-player-bar-layout]")?.getAttribute("data-player-bar-layout") ?? "none";
      if (seen[seen.length - 1] !== value) seen.push(value);
      if (++count < frames) requestAnimationFrame(tick);
      else done(seen);
    };
    tick();
  }), frames);
}

test("the bar widens again when the game log closes, and settles", async ({ page }) => {
  await load(page, 1440, 900, "open");
  const bar = page.locator("[data-player-bar-layout]");
  await expect(bar).toHaveAttribute("data-player-bar-layout", "compact");
  expect(await barLayouts(page)).toEqual(["compact"]);
  await page.getByRole("button", { name: /close/i }).first().click();
  await expect(bar).toHaveAttribute("data-player-bar-layout", "full");
  expect(await barLayouts(page)).toEqual(["full"]);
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
    // Drawn, not doubled: the saved 200% would take 400px of this 704px board.
    await expect.poll(async () => (await rail.boundingBox())!.width).toBeLessThan(260);
    for (const control of [
      page.getByTestId("bar-manual"),
      page.locator('[data-player-bar-layout] [aria-label^="Priority control"]'),
      page.locator('[data-player-bar-layout] button[data-phase-current="true"]').filter({ visible: true }),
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
    await load(page, width, height, log, 7, seats);
    const buttons = page.locator("[data-player-hud-side-controls] button");
    const clickable = () => buttons.evaluateAll((nodes) => nodes.map((node) => {
      const box = node.getBoundingClientRect();
      return [0.2, 0.5, 0.8].every((at) => node.contains(document.elementFromPoint(box.left + box.width * at, box.top + box.height / 2)));
    }));
    await expect(buttons).toHaveCount(0);
    // Passing priority once makes Undo available; Manual now lives on the bar.
    await page.locator('[data-flex-zone="actionRail"]').getByRole("button", { name: "Begin Combat", exact: true }).click();
    await expect(buttons).toHaveCount(1);
    await expect.poll(clickable).toEqual([true]);
    const bar = page.locator("[data-player-bar-layout]");
    const current = bar.locator('[data-phase-current="true"]:visible');
    await expect(current).toHaveCount(1);
    await expect(current).toBeVisible();
    await current.click({ trial: true });
    const missed = await current.evaluate((button) => {
      const box = button.getBoundingClientRect();
      const cx = box.left + box.width / 2, cy = box.top + box.height / 2;
      return [[cx - 15, cy], [cx + 15, cy], [cx, cy - 15], [cx, cy + 15]]
        .some(([x, y]) => !button.contains(document.elementFromPoint(x, y)));
    });
    expect(missed, "the current phase keeps its 32px mouse target").toBe(false);
    expect((await bar.boundingBox())!.width).toBeGreaterThan(220);
    await buttons.first().click();
    await expect(buttons).toHaveCount(0);
  });
}

/** Sample painted frames, not only the final layout: a temporary lift is a jump
 *  too. Include each chip and card as well as their enclosing surfaces. */
function chromeBoxes(page: Page, frames = 30) {
  return page.evaluate((frames) => {
    const { promise, resolve } = Promise.withResolvers<Record<string, number[][]>[]>();
    const seen: Record<string, number[][]>[] = [];
    const tick = () => {
      const selectors = {
        bar: "[data-player-bar-layout]",
        hand: "[data-player-hand]",
        cards: "[data-hand-card]",
        actions: '[data-testid="action-column"]',
        status: '[data-testid="action-rail-status-row"]',
        chips: '[data-testid="action-rail-status-row"] > *',
        hints: "[data-rail-nudge]",
      };
      seen.push(Object.fromEntries(Object.entries(selectors).map(([name, selector]) => [
        name, Array.from(document.querySelectorAll(selector), (node) => {
          const { x, y, width, height } = node.getBoundingClientRect();
          return [x, y, width, height];
        }),
      ])));
      if (seen.length < frames) requestAnimationFrame(tick);
      else resolve(seen);
    };
    requestAnimationFrame(tick);
    return promise;
  }, frames);
}

for (const touch of [false, true]) test.describe(`Undo without jumping (${touch ? "touch" : "mouse"})`, () => {
  test.use({ hasTouch: touch });
  for (const [width, height] of touch
    ? [[1024, 768], [1024, 1366], [1180, 820], [1366, 1024]] as const
    : [[1024, 768], [1920, 1080]] as const) {
    test(`keeps every existing box fixed at ${width}x${height} with the log open`, async ({ page }) => {
      await load(page, width, height, "open");
      const undo = page.locator("[data-undo-button]");
      const rail = page.locator('[data-flex-zone="actionRail"]');
      const host = rail.locator("[data-player-hud-side-host]");
      await expect(undo).toHaveCount(0);
      await expect(host).toBeHidden();
      // Wait for the initial fit, then take the unchanged baseline.
      expect(await barLayouts(page)).toHaveLength(1);
      const [before] = await chromeBoxes(page, 1);
      expect(before.bar).toHaveLength(1);
      expect(before.hand).toHaveLength(1);
      expect(before.cards).toHaveLength(7);
      expect(before.actions).toHaveLength(1);
      // The bar stands clear of the action panel, not against it.
      const barBox = (await page.locator("[data-player-bar-layout]").boundingBox())!;
      const panelBox = (await page.locator("[data-mobile-action-right]").boundingBox())!;
      expect(panelBox.x - (barBox.x + barBox.width)).toBeGreaterThanOrEqual(6);
      const appearance = chromeBoxes(page, 60);
      await rail.getByRole("button", { name: "Begin Combat", exact: true }).click();
      await expect(undo).toBeVisible();
      // In the rail where the slot is narrow, else beside the bar.
      const docked = (await host.locator("[data-undo-button]").count()) > 0;
      if (width === 1024) expect(docked).toBe(true);
      // The one-time first-run hint may yield its space to Undo; it never moves.
      for (const boxes of [...await appearance, ...await chromeBoxes(page)]) {
        expect(boxes).toEqual({ ...before, hints: boxes.hints.length ? before.hints : [] });
      }
      const undoBox = (await undo.boundingBox())!;
      const railBody = (await rail.locator("[data-mobile-action-right]").boundingBox())!;
      expect(undoBox.y + undoBox.height / 2 - (touch ? 22 : undoBox.height / 2)).toBeGreaterThanOrEqual(0);
      if (docked) expect(undoBox.y + undoBox.height / 2 + (touch ? 22 : undoBox.height / 2)).toBeLessThanOrEqual(railBody.y);
      expect(undoBox.x).toBeGreaterThanOrEqual(0);
      expect(undoBox.x + undoBox.width + (touch ? 8 : 0)).toBeLessThanOrEqual(width);
      if (touch) await expectReach44(undo);
      await undo.click({ trial: true });
      await undo.focus();
      await page.keyboard.press("Tab");
      // The next stop is further down the rail: the first-run hint while it
      // shows, else the hand badge.
      if (docked) await expect(rail.locator(":focus")).toHaveText(/Dismiss|hand/i);
      expect(await barLayouts(page)).toHaveLength(1);
      const disappearance = chromeBoxes(page, 60);
      await undo.click();
      await expect(undo).toHaveCount(0);
      await expect(host).toBeHidden();
      for (const boxes of [...await disappearance, ...await chromeBoxes(page)]) {
        expect(boxes).toEqual({ ...before, hints: boxes.hints.length ? before.hints : [] });
      }
    });
  }

  test("keeps Undo reachable while the HUD is dragged and the rail is scaled and dragged", async ({ page }) => {
    await load(page, 1024, 768, "open");
    // The first-run hint shares the rail and comes and goes on its own.
    await page.addStyleTag({ content: "[data-rail-nudge] { display: none !important }" });
    const rail = page.locator('[data-flex-zone="actionRail"]');
    const undo = page.locator("[data-undo-button]");
    await rail.getByRole("button", { name: "Begin Combat", exact: true }).click();
    await expect(rail.locator("[data-undo-button]")).toBeVisible();
    const home = (await undo.boundingBox())!;
    const railHome = (await rail.boundingBox())!;
    const drag = async (x: number, y: number, dx: number, dy: number) => {
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x + dx, y + dy, { steps: 12 });
      await page.mouse.up();
    };
    await page.keyboard.press("Control+Shift+L");
    const bar = (await page.locator("[data-player-bar-layout]").boundingBox())!;
    await drag(bar.x + bar.width / 2, bar.y + 2, -35, -40);
    expect(await undo.boundingBox()).toEqual(home);
    // Shrink through the real grip: the dock must not halve the touch target.
    const grip = (await rail.getByRole("slider", { name: "Resize" }).boundingBox())!;
    await drag(grip.x + grip.width / 2, grip.y + grip.height / 2, 45, 0);
    await expect.poll(() => rail.evaluate((node) => node.getBoundingClientRect().width / (node as HTMLElement).offsetWidth)).toBeLessThan(0.9);
    // Scaling's pointer gesture can also carry the draggable rail. Restore
    // its right edge and drag it upward, using the body rather than the portal.
    const railBox = (await rail.boundingBox())!;
    const moved = (await rail.locator("[data-mobile-action-right]").boundingBox())!;
    const dx = railHome.x + railHome.width - railBox.x - railBox.width;
    await drag(moved.x + moved.width / 2, moved.y + 2, dx, -40);
    await page.keyboard.press("Control+Shift+L");
    // A smaller or moved rail may hand the bar enough room to take Undo back;
    // wherever it is, it stays on screen, clickable and a full touch target.
    await expect(undo).toBeVisible();
    await expect(undo).toBeInViewport({ ratio: 1 });
    await undo.click({ trial: true });
    // The shared 44px measure cannot read a counter-zoomed pseudo-element, so
    // press 21.5px above and below the centre instead.
    if (touch) expect(await undo.evaluate((button) => {
      const box = button.getBoundingClientRect();
      const x = box.left + box.width / 2, y = box.top + box.height / 2;
      return [-21.5, 21.5].every((dy) => button.contains(document.elementFromPoint(x, y + dy)));
    })).toBe(true);
  });
});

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
        actions: rail.getByRole("button", { name: /^(Begin Combat|Pass turn)$/ }),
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

test("the boxes around the bar take no pointer at its rounded corners", async ({ page }) => {
  await load(page, 1920, 1080, "closed", 1);
  const card = page.locator("[data-hand-card]");
  const bar = page.locator("[data-player-bar-layout]");
  await page.waitForTimeout(600);
  const resting = (await card.boundingBox())!;
  // Reposition the real bar so its top-left rounded cutout exposes the middle
  // of a real card, not empty board. No styles or hit-test layers are altered.
  const point = { x: resting.x + resting.width / 2, y: resting.y + 40 };
  await page.keyboard.press("Control+Shift+L");
  const home = (await bar.boundingBox())!;
  const grip = { x: home.x + home.width / 2, y: home.y + 2 };
  await page.mouse.move(grip.x, grip.y);
  await page.mouse.down();
  await page.mouse.move(grip.x + point.x - home.x - 1, grip.y + point.y - home.y - 1, { steps: 12 });
  await page.mouse.up();
  await page.keyboard.press("Control+Shift+L");
  await page.mouse.move(10, 10);
  await page.waitForTimeout(600);
  const moved = (await bar.boundingBox())!;
  const corner = { x: moved.x + 1, y: moved.y + 1 };
  expect(Math.abs(corner.x - point.x)).toBeLessThan(3);
  expect(Math.abs(corner.y - point.y)).toBeLessThan(3);
  // The resting hand now clips at the bar top, so a point just below that edge
  // must expose neither a card nor the bar's own box (the rounded cutout is
  // real; a HUD wrapper or the bar's rectangle over it would take the pointer).
  expect(await page.evaluate(({ x, y }) => {
    const hit = document.elementFromPoint(x, y);
    return {
      card: hit?.closest("[data-hand-card]") != null,
      bar: hit?.closest("[data-player-bar-layout]") != null,
    };
  }, corner)).toEqual({ card: false, bar: false });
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
  const point = (target: typeof card, leave: boolean) => target.evaluate((node, leave) => {
    const rect = node.getBoundingClientRect();
    const init = { bubbles: true, pointerType: "mouse", clientX: rect.x + rect.width / 2 };
    node.dispatchEvent(new PointerEvent("pointerover", { ...init, clientY: rect.top + 4 }));
    node.dispatchEvent(new MouseEvent("mouseover", { ...init, clientY: rect.top + 4 }));
    if (!leave) return;
    for (const step of [1, 2, 3]) {
      node.dispatchEvent(new PointerEvent("pointermove", { ...init, clientY: rect.top + 4 + 30 * step }));
    }
    node.dispatchEvent(new PointerEvent("pointerout", init));
    node.dispatchEvent(new MouseEvent("mouseout", init));
  }, leave);

  // Across the card and off it, as a reach for the bar goes.
  await point(card, true);
  await page.waitForTimeout(600);
  expect((await card.boundingBox())!.y).toBeCloseTo(box.y, 0);
  await expect(page.locator("[data-card-preview]")).toHaveCount(0);

  // The same card, with the real pointer brought to rest on it.
  await page.mouse.move(box.x + box.width / 2, box.y + 20);
  await expect.poll(async () => box.y - (await card.boundingBox())!.y).toBeGreaterThan(4);
  await expect.poll(preview).toContain("Island");

  // With that preview open, crossing a second card changes nothing, then or later.
  await point(other, true);
  await page.waitForTimeout(600);
  expect(await preview()).toContain("Island");
  expect(await preview()).not.toContain("Forest");

  // A pointer that stays on the second card does switch it.
  await point(other, false);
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
    await page.mouse.move(x, bar.y - 4);
    await page.waitForTimeout(800);
    // A hand's small tremor, which re-tests what is under the pointer.
    const tops: number[] = [];
    for (let i = 0; i < 12; i++) {
      await page.mouse.move(x + (i % 2), bar.y - 4);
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

test("a pointer resting low on the end card survives jitter, and moving onto the neighbour lifts it", async ({ page }) => {
  await load(page, 1440, 900, "closed", 15, 2, "no-preference");
  await page.waitForTimeout(1500);
  const layers = () => page.evaluate(() => Array.from(document.querySelectorAll("[data-hand-peek]"), (layer) => layer.getAttribute("data-hand-peek")));
  const endIndex = 14;
  const end = page.locator("[data-hand-card]").last();
  const box = (await end.boundingBox())!;
  const bar = (await page.locator("[data-player-bar-layout]").boundingBox())!;
  // A painted point low on the tilted end card, just above the bar.
  const at = await page.evaluate(({ left, width, top, bottom, barTop, index }) => {
    const card = document.querySelectorAll("[data-hand-card]")[index];
    for (let y = Math.min(top + bottom, barTop) - 4; y > top + 8; y -= 5) {
      for (const fx of [0.5, 0.4, 0.6, 0.3, 0.7]) {
        const x = left + width * fx;
        if (document.elementFromPoint(x, y)?.closest("[data-hand-card]") === card) return { x, y };
      }
    }
    return null;
  }, { left: box.x, width: box.width, top: box.y, bottom: box.height, barTop: bar.y, index: endIndex });
  expect(at).not.toBeNull();

  await page.mouse.move(at!.x, at!.y);
  await expect.poll(async () => (await layers())[endIndex], { timeout: 5_000 }).toBe("active");
  // 1px jitters stay on the patch: the card never settles and re-lifts.
  for (let i = 0; i < 8; i++) {
    await page.mouse.move(at!.x + (i % 2), at!.y);
    await page.waitForTimeout(60);
    expect((await layers())[endIndex]).toBe("active");
  }

  // The last card has no card after it, so its patch is the whole card: one fan
  // step left is not enough to leave it. Hand the hover to the neighbour by a
  // painted point of its own instead.
  const neighbour = await page.evaluate(({ x, y, index }) => {
    const card = document.querySelectorAll("[data-hand-card]")[index - 1];
    for (let across = 4; across <= 160; across += 2) {
      for (const down of [0, 2, -2]) {
        const point = { x: x - across, y: y + down };
        if (document.elementFromPoint(point.x, point.y)?.closest("[data-hand-card]") === card) return point;
      }
    }
    return null;
  }, { x: at!.x, y: at!.y, index: endIndex });
  expect(neighbour).not.toBeNull();
  await page.mouse.move(neighbour!.x, neighbour!.y);
  await expect.poll(async () => (await layers())[endIndex - 1], { timeout: 5_000 }).toBe("active");

});

test("a press on the hold patch selects the card it keeps", async ({ page }) => {
  // No land drop left: the hovered land is not playable, so the only fan glow
  // this click can produce is the selection ring.
  await load(page, 1440, 900, "closed", 7, 2, "no-preference", 0, 0, stateWithLandsSpent());
  await page.waitForTimeout(1500);
  const at = await lowPointOnHandCard(page, 3);
  expect(at).not.toBeNull();
  const id = await restOnHoldPatch(page, at!);
  const card = page.locator(`[data-hand-card][data-object-id="${id}"]`);
  await expect(card.locator(".hand-fan-glow")).toHaveCount(0);

  await page.mouse.down();
  await page.mouse.up();

  await expect(card.locator(".hand-fan-glow")).toHaveCount(1);
});

test("a sideways press on the hold patch reorders the card it keeps", async ({ page }) => {
  await load(page, 1440, 900, "closed", 7, 2, "no-preference");
  await page.waitForTimeout(1500);
  const before = await page.evaluate(() => Array.from(
    document.querySelectorAll<HTMLElement>("[data-hand-card]"),
    (card) => card.getAttribute("data-object-id"),
  ));
  const at = await lowPointOnHandCard(page, 3);
  expect(at).not.toBeNull();
  const id = await restOnHoldPatch(page, at!);
  const index = before.indexOf(id);
  expect(index).toBeGreaterThanOrEqual(0);
  // Land the pointer in the next insertion slot: between the centres of the
  // two cards after the held one, which the reorder slot reads as index + 1.
  const target = await page.evaluate((index) => {
    const cards = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-card]"));
    const centre = (card: HTMLElement) => {
      const box = card.getBoundingClientRect();
      return box.left + box.width / 2;
    };
    const next = cards[index + 1];
    if (!next) return null;
    const after = cards[index + 2];
    return after ? (centre(next) + centre(after)) / 2 : centre(next) + 20;
  }, index);
  expect(target).not.toBeNull();
  expect(target!).toBeGreaterThan(at!.x);

  await page.mouse.down();
  await page.mouse.move(target!, at!.y, { steps: 8 });
  await page.mouse.up();

  const expected = before.slice();
  expected.splice(index, 1);
  expected.splice(index + 1, 0, id);
  await expect.poll(() => page.evaluate(() => Array.from(
    document.querySelectorAll<HTMLElement>("[data-hand-card]"),
    (card) => card.getAttribute("data-object-id"),
  )), { timeout: 10_000 }).toEqual(expected);
});

test("an upward press on the hold patch plays the card it keeps", async ({ page }) => {
  await load(page, 1440, 900, "closed", 7, 2, "no-preference");
  await page.waitForTimeout(1500);
  const at = await lowPointOnHandCard(page, 1);
  expect(at).not.toBeNull();
  const id = await restOnHoldPatch(page, at!);

  await page.mouse.down();
  await page.mouse.move(at!.x, at!.y - 140, { steps: 10 });
  await page.mouse.up();

  await expect(page.locator(`[data-hand-card][data-object-id="${id}"]`)).toHaveCount(0, { timeout: 10_000 });
  await expect(page.locator(`[data-permanent-card="${id}"]`)).toHaveCount(1, { timeout: 10_000 });
});

test("a dense hand hands a low hover from its first card to the second", async ({ page }) => {
  await load(page, 1440, 900, "closed", 24, 2, "no-preference");
  await page.waitForTimeout(1500);
  const at = await lowPointOnHandCard(page, 0);
  expect(at).not.toBeNull();
  const id = await restOnHoldPatch(page, at!);
  expect(await page.locator("[data-hand-card]").first().getAttribute("data-object-id")).toBe(id);
  // One fan step: the strip the next card's negative margin leaves visible. The
  // first card's patch is anchored to that strip, so crossing the boundary is
  // what hands the hover over. Hunt the nearest painted point of the second
  // card, at most a step plus the first card's tilt away.
  const geometry = await page.evaluate(() => {
    const cards = document.querySelectorAll<HTMLElement>("[data-hand-card]");
    return {
      step: cards[0].offsetWidth + Math.min(0, Number.parseFloat(getComputedStyle(cards[1]).marginLeft) || 0),
    };
  });
  expect(geometry.step).toBeGreaterThan(0);
  const reach = Math.ceil(geometry.step) + 24;
  const next = await page.evaluate(({ x, y, reach }) => {
    const second = document.querySelectorAll<HTMLElement>("[data-hand-card]")[1];
    for (let across = 0; across <= reach; across += 2) {
      for (const down of [0, 2]) {
        const candidate = { x: x + across, y: y + down };
        if (document.elementFromPoint(candidate.x, candidate.y)?.closest("[data-hand-card]") === second) return candidate;
      }
    }
    return null;
  }, { x: at!.x, y: at!.y, reach });
  expect(next).not.toBeNull();

  await page.mouse.move(next!.x, next!.y);

  const layers = () => page.evaluate(() => Array.from(
    document.querySelectorAll("[data-hand-peek]"),
    (layer) => layer.getAttribute("data-hand-peek"),
  ));
  await expect.poll(async () => (await layers())[1], { timeout: 5_000 }).toBe("active");
  expect((await layers())[0]).toBe("resting");
});

/** The lowest point of hand card `index` at `x`, clear of the bar. */
async function paintedAtX(page: Page, x: number, index: number) {
  return page.evaluate(({ x, index }) => {
    const card = document.querySelectorAll<HTMLElement>("[data-hand-card]")[index];
    const bar = document.querySelector<HTMLElement>("[data-player-bar-layout]");
    if (!card || !bar) return null;
    const bounds = card.getBoundingClientRect();
    const barTop = bar.getBoundingClientRect().top;
    for (let y = Math.min(bounds.bottom, barTop) - 4; y > bounds.top + 8; y -= 2) {
      if (document.elementFromPoint(x, y)?.closest("[data-hand-card]") === card) return { x, y };
    }
    return null;
  }, { x, index });
}

test("a press just across a card's exposed-strip boundary goes to the neighbour", async ({ page }) => {
  // No land drop left: a fan glow can only be the click's selection ring.
  await load(page, 1440, 900, "closed", 7, 2, "no-preference", 0, 0, stateWithLandsSpent());
  await page.waitForTimeout(1500);
  const heldIndex = 3;
  // The held card's strip ends where the next card's layout begins. Rest a
  // strip's quarter in from that edge: a pointer-centred patch would reach
  // half a strip past it and keep the press.
  const boundary = await page.evaluate((index) => {
    const cards = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-card]"));
    const next = cards[index + 1];
    return next.parentElement!.getBoundingClientRect().left + next.offsetLeft;
  }, heldIndex);
  const strip = await page.evaluate((index) => {
    const cards = document.querySelectorAll<HTMLElement>("[data-hand-card]");
    return cards[index].offsetWidth
      + Math.min(0, Number.parseFloat(getComputedStyle(cards[index + 1]).marginLeft) || 0);
  }, heldIndex);
  let at: { x: number; y: number } | null = null;
  for (const step of [0.25, 0.2, 0.15, 0.1, 0.05]) {
    at = await paintedAtX(page, boundary - Math.max(4, Math.round(strip * step)), heldIndex);
    if (at !== null) break;
  }
  expect(at).not.toBeNull();
  const heldId = await restOnHoldPatch(page, at!);
  expect(heldId).toBe(await page.locator("[data-hand-card]").nth(heldIndex).getAttribute("data-object-id"));

  // The patch is the held card's own resting strip: it stops on the next card's
  // left edge, give or take the 2px that only has to contain the pointer.
  const patch = await page.evaluate(() => {
    const node = document.querySelector<HTMLElement>("[data-hand-hold-patch]");
    const held = node?.closest("[data-hand-peek]")?.querySelector<HTMLElement>("[data-hand-card]");
    const cards = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-card]"));
    const next = held ? cards[cards.indexOf(held) + 1] : undefined;
    if (!node || !held || !next) return null;
    const box = node.getBoundingClientRect();
    return {
      right: box.right,
      nextLeft: next.parentElement!.getBoundingClientRect().left + next.offsetLeft,
    };
  });
  expect(patch).not.toBeNull();
  expect(patch!.right).toBeLessThanOrEqual(patch!.nextLeft + 2);

  // Just past that boundary is the neighbour's strip, not this patch: the press
  // there selects the neighbour instead of the card it had kept.
  const across = await page.evaluate(({ x, index }) => {
    const next = document.querySelectorAll<HTMLElement>("[data-hand-card]")[index + 1];
    for (const offset of [4, 8, 2, 12]) {
      const px = x + offset;
      const barTop = document.querySelector("[data-player-bar-layout]")!.getBoundingClientRect().top;
      const bounds = next.getBoundingClientRect();
      for (let y = Math.min(bounds.bottom, barTop) - 4; y > bounds.top + 8; y -= 2) {
        if (document.elementFromPoint(px, y)?.closest("[data-hand-card]") === next) {
          return { x: px, y, id: next.getAttribute("data-object-id") };
        }
      }
    }
    return null;
  }, { x: patch!.nextLeft, index: heldIndex });
  expect(across).not.toBeNull();

  await page.mouse.move(across!.x, across!.y);
  await page.mouse.down();
  await page.mouse.up();

  await expect(page.locator(`[data-hand-card][data-object-id="${across!.id}"] .hand-fan-glow`)).toHaveCount(1);
  await expect(page.locator(`[data-hand-card][data-object-id="${heldId}"] .hand-fan-glow`)).toHaveCount(0);
});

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
        await load(page, width, height, log);
        await page.locator('[data-flex-zone="actionRail"]').getByRole("button", { name: "Begin Combat", exact: true }).click();
        const bar = page.locator("[data-player-bar-layout]");
        const side = page.locator("[data-player-hud-side-controls] button");
        await expect(side).toHaveCount(1);
        await expectReach44(side);
        await expectReach44(bar.getByTestId("bar-mode-chip"));
        await expectReach44(bar.getByTestId("bar-manual"));
        // Undo must leave the real current-phase tile visible and unobstructed.
        const current = bar.locator('[data-phase-current="true"]:visible');
        await expect(current).toHaveCount(1);
        await expect(current).toBeVisible();
        await expect(current).toHaveAttribute("aria-label", /ombat/);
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
        await expectReach44(tiles);
        const triggers = bar.getByRole("button", { name: /Open phase stop settings\.$|^Show more bar details$/ }).filter({ visible: true });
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
      await load(page, width, height, "closed");
      await page.locator('[data-flex-zone="actionRail"]').getByRole("button", { name: "Begin Combat", exact: true }).click();
      const side = page.locator("[data-player-hud-side-controls] button");
      await expect(side).toHaveCount(1);
      await expectReach44(side);
      await expectReach44(page.getByTestId("bar-manual").filter({ visible: true }));
    });
  }
});

test("a card dragged from the lifted hand is drawn over the bar", async ({ page }) => {
  await load(page, 1280, 800, "closed");
  // The slim layout moves each card, not the lift wrapper: measure the card.
  const cardTop = () => page.locator("[data-hand-card]").first().evaluate((node) => node.getBoundingClientRect().top);
  const liftTop = () => page.locator("[data-hand-lift]").evaluate((node) => node.getBoundingClientRect().top);
  const resting = await cardTop();
  const liftBefore = await liftTop();
  await page.locator("[data-player-hand]").dispatchEvent("click");
  // The lift has finished once the cards stop moving.
  await page.waitForTimeout(600);
  expect(resting - await cardTop()).toBeGreaterThan(40);
  const lifted = liftBefore;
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
    ([x, y, lifted]) => ({
      card: document.elementFromPoint(x, y)?.closest("[data-hand-card]") != null,
      lifted: Math.abs(document.querySelector("[data-hand-lift]")!.getBoundingClientRect().top - lifted) < 2,
    }),
    [x, y, lifted],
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
    // The plain middle of the visible face, below the title/mana-symbol band
    // (which may still be loading) and above the bar's clip. The probe follows
    // the card: a resting hand whose peek no longer reaches the wash must still
    // never have the wash drawn over any of it.
    const y = Math.min(card.y + card.height * 0.5, height - 12);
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
// trigger away.
test("the compact stop popover closes when the bar widens past it", async ({ page }) => {
  await load(page, 1024, 768, "closed");
  const bar = page.locator("[data-player-bar-layout]");
  let width = 1024;
  while (width < 1700 && (await bar.getAttribute("data-player-bar-layout")) !== "compact") {
    width += 20;
    await page.setViewportSize({ width, height: 768 });
    await page.waitForTimeout(200);
  }
  await expect(bar).toHaveAttribute("data-player-bar-layout", "compact");
  await bar.getByRole("button", { name: /Open phase stop settings\.$/ }).filter({ visible: true }).click();
  await expect(page.getByRole("menu")).toBeVisible();
  const stop = page.getByRole("menu").getByRole("button").nth(4);
  const name = (await stop.getAttribute("aria-label"))!;
  await stop.focus();
  await page.setViewportSize({ width: 2200, height: 1080 });
  await expect(bar).toHaveAttribute("data-player-bar-layout", "full");
  await expect(page.getByRole("menu")).toHaveCount(0);
  // The focus goes to the same step's control on the bar, not to the page.
  await expect(bar.getByRole("button", { name, exact: true }).filter({ visible: true })).toBeFocused();
});

// A turn cycle changes the step name, who the table waits on and what the action
// button says. None of that may move the bar or the action panel.
for (const [width, height, log, touch] of [[1440, 900, "open", false], [1366, 1024, "open", true]] as const) test.describe(`${width}x${height} turn cycle`, () => {
  test.use({ hasTouch: touch, isMobile: touch });
  test(`nothing moves as a four-player turn goes on, ${width}x${height} with the log ${log}`, async ({ page }) => {
    test.setTimeout(120_000);
    await load(page, width, height, log, 4, 4, "reduce", 12);
    // The one-time first-run hint sits under Undo in the rail and comes and goes.
    await page.addStyleTag({ content: "[data-rail-nudge] { display: none !important }" });
    // Measure the stable HUD once the first undoable action exposes Undo.
    await page.getByTestId("action-column").getByRole("button", { name: "Begin Combat", exact: true }).click();
    await expect(page.locator("[data-undo-button]")).toBeVisible();
    const action = page.getByTestId("action-column").locator("> :last-child");

    const read = () => page.evaluate(() => {
      const box = (element: Element) => {
        const rect = element.getBoundingClientRect();
        return [rect.x, rect.y, rect.width, rect.height];
      };
      const row = document.querySelector('[data-testid="action-rail-status-row"]')!;
      const status = row.querySelector('[role="status"]')!;
      return {
        step: document.querySelector("[data-phase-current]")?.getAttribute("aria-label") ?? "",
        status: status.textContent ?? "",
        boxes: {
          bar: box(document.querySelector("[data-player-bar-layout]")!),
          sideControls: box(document.querySelector("[data-player-hud-side-controls]")!),
          status: box(status),
          column: box(document.querySelector('[data-testid="action-column"]')!),
          mode: box(document.querySelector('[data-testid="bar-mode-chip"]')!),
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
      seen.set(`${now.step}|${now.status}`, now);
      steps.add(now.step);
      statuses.add(now.status);
      const next = action.getByRole("button").last();
      if (await next.isEnabled()) await next.click({ timeout: 1000 });
      expect(steps.size, "several steps were seen").toBeGreaterThanOrEqual(4);
      expect(statuses.size, "the table waited on more than one seat").toBeGreaterThanOrEqual(3);
    }).toPass({ timeout: 60_000, intervals: [100] });

    const readings = [...seen.values()];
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

// Whatever already sits beside the bar stays put when Undo appears. The sandbox
// life button is one such control, but only exists in a development sandbox, so
// a stand-in takes its place at the head of the column.
for (const [width, height, log, touch] of [[1440, 900, "open", false], [1366, 1024, "open", true]] as const) test.describe(`${width}x${height} Undo appearing, log ${log}`, () => {
  test.use({ hasTouch: touch, isMobile: touch });
  test(`nothing beside or on the bar moves when Undo appears, ${width}x${height} with the log ${log}`, async ({ page }) => {
    await load(page, width, height, log, 4, 4, "reduce", 12);
    await page.addStyleTag({ content: "[data-rail-nudge] { display: none !important }" });
    await page.locator("[data-player-hud-side-controls]").evaluate((column) => {
      const stand = document.createElement("button");
      stand.setAttribute("data-stand-in", "");
      stand.textContent = "Life";
      stand.style.height = "25px";
      column.prepend(stand);
    });
    const read = () => page.evaluate(() => Object.fromEntries(Object.entries({
      standIn: "[data-stand-in]",
      bar: "[data-player-bar-layout]",
      mode: '[data-testid="bar-mode-chip"]',
      column: '[data-testid="action-column"]',
      status: '[data-testid="action-rail-status-row"] [role="status"]',
      hand: "[data-player-hand]",
    }).map(([name, selector]) => {
      const rect = document.querySelector(selector)!.getBoundingClientRect();
      return [name, [rect.x, rect.y, rect.width, rect.height].map(Math.round).join(",")];
    })));

    await page.waitForTimeout(1500);
    await expect(page.locator("[data-undo-button]")).toHaveCount(0);
    const before = await read();
    await page.getByTestId("action-column").getByRole("button", { name: "Begin Combat", exact: true }).click();
    await expect(page.locator("[data-undo-button]")).toBeVisible();
    await expect.poll(read).toEqual(before);
  });
});

test("Undo stays on screen when the action rail is dragged to the top", async ({ page }) => {
  await load(page, 1024, 768, "open");
  await page.addStyleTag({ content: "[data-rail-nudge] { display: none !important }" });
  const rail = page.locator('[data-flex-zone="actionRail"]');
  const column = rail.locator("[data-mobile-action-right]");
  const undo = page.locator("[data-undo-button]");
  await page.keyboard.press("Control+Shift+L");
  const home = (await column.boundingBox())!;
  const grab = (await rail.locator("[data-action-button-panel]").boundingBox())!;
  const x = grab.x + grab.width / 2, y = grab.y + grab.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x, y - home.y + 4, { steps: 12 });
  await page.mouse.up();
  await page.keyboard.press("Control+Shift+L");
  await expect.poll(async () => (await column.boundingBox())!.y).toBeLessThan(20);
  const read = () => page.evaluate(() => ["[data-player-bar-layout]", "[data-player-hand]", "[data-action-button-panel]"].map((selector) => {
    const rect = document.querySelector(selector)!.getBoundingClientRect();
    return [rect.x, rect.y, rect.width, rect.height].map(Math.round).join(",");
  }));
  await page.waitForTimeout(500);
  const before = await read();
  const begin = rail.getByRole("button", { name: "Begin Combat", exact: true });
  await begin.click();
  await expect(undo).toBeVisible();
  await expect(undo).toBeInViewport({ ratio: 1 });
  expect(await read()).toEqual(before);
  await undo.click();
  await expect(begin).toBeVisible();
});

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
  const row = page.getByTestId("action-rail-status-row");
  const hud = page.locator('[data-player-hud="0"]');
  const rowRight = async () => { const box = (await row.boundingBox())!; return box.x + box.width; };
  // Drag the HUD toward the rail until about 105px is left beside it: room for
  // the phase chip or the pair on a line, but not both.
  const box = (await hud.boundingBox())!;
  const dx = await rowRight() - 105 - (box.x + box.width);
  await page.keyboard.press("Control+Shift+L");
  const x = box.x + box.width / 2, y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + dx, y, { steps: 12 });
  await page.mouse.up();
  await page.keyboard.press("Control+Shift+L");
  await expect.poll(async () => { const at = (await hud.boundingBox())!; return await rowRight() - at.x - at.width; }).toBeLessThan(130);
  const controls = [
    row.getByRole("button", { name: /main/i }).first(),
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
  for (const control of controls) await control.click({ trial: true });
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
    const widths = new Map<string, number>();
    for (const [name, make] of widthStates) {
      await page.goto("/");
      await page.getByRole("button", { name: "Load Game State", exact: true }).click();
      await page.getByRole("textbox").fill(JSON.stringify(make(stateWithHand(7))));
      await page.getByRole("button", { name: "Load", exact: true }).click();
      await expect(page.locator("[data-hand-card]")).toHaveCount(7);
      await page.waitForTimeout(800);
      widths.set(name, (await page.locator("[data-player-bar-layout]").boundingBox())!.width);
    }
    const all = [...widths.values()];
    test.info().annotations.push({ type: "bar width by state", description: JSON.stringify([...widths]) });
    expect(Math.max(...all) - Math.min(...all)).toBeLessThanOrEqual(1);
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
      return { scale, touchTablet, bar: bar.getBoundingClientRect().width, slot: room };
    });
    // The case's own pointer decides the width it is held to, not the other way round.
    expect(read.touchTablet).toBe(touch && width >= 700 && height >= 700);
    const nominal = (touch ? 970 : 800) * read.scale;
    // Where the table is far wider than the bar, only the nominal width will do:
    // a frame that clamps itself would otherwise be its own oracle.
    // At 1600 the open log can legitimately take the room, so there the nominal
    // width is asserted only where the slot has it to give.
    if (width >= 1920 || read.slot >= nominal) expect(Math.abs(read.bar - nominal)).toBeLessThanOrEqual(1);
    const expected = Math.min(nominal, read.slot);
    test.info().annotations.push({ type: "bar, scale, room", description: `${read.bar}px, ${read.scale}, ${read.slot}px` });
    expect(Math.abs(read.bar - expected)).toBeLessThanOrEqual(1);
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
        seen.push([name, await bar.getAttribute("data-player-bar-layout"), (await bar.boundingBox())!.width]);
      }
      test.info().annotations.push({ type: "layout and width by state", description: JSON.stringify(seen) });
      expect(seen.map(([, layout]) => layout)).toEqual(seen.map(() => "full"));
      const widths = seen.map(([, , w]) => w);
      expect(Math.max(...widths) - Math.min(...widths)).toBeLessThanOrEqual(1);
    });
  });
}

test("a press where the neighbour showed before the end card lifted still selects the neighbour", async ({ page }) => {
  // The end card is tilted, so a strip of its neighbour is painted inside the
  // end card's upright box. Lifting the end card must not take that strip.
  await load(page, 1440, 900, "closed", 15, 2, "no-preference", 0, 0, stateWithLandsSpent(15));
  await page.waitForTimeout(1500);
  const points = await page.evaluate(() => {
    const cards = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-card]"));
    const end = cards[cards.length - 1];
    const before = cards[cards.length - 2];
    const layer = end.closest<HTMLElement>("[data-hand-peek]")!;
    const uprightLeft = layer.getBoundingClientRect().left + end.offsetLeft;
    const barTop = document.querySelector("[data-player-bar-layout]")!.getBoundingClientRect().top;
    for (let y = barTop - 4; y > barTop - 80; y -= 4) {
      const x = uprightLeft + 3;
      if (document.elementFromPoint(x, y)?.closest("[data-hand-card]") !== before) continue;
      for (let across = 30; across <= end.offsetWidth - 10; across += 6) {
        const rest = { x: uprightLeft + across, y };
        if (document.elementFromPoint(rest.x, rest.y)?.closest("[data-hand-card]") === end) {
          return { rest, press: { x, y }, id: before.getAttribute("data-object-id") };
        }
      }
    }
    return null;
  });
  expect(points).not.toBeNull();

  await page.mouse.move(points!.rest.x, points!.rest.y);
  await expect(page.locator("[data-hand-hold-patch]")).toHaveCount(1);
  await page.mouse.move(points!.press.x, points!.press.y);
  await page.mouse.down();
  await page.mouse.up();

  await expect(page.locator(`[data-hand-card][data-object-id="${points!.id}"] .hand-fan-glow`)).toHaveCount(1);
  await expect(page.locator(".hand-fan-glow")).toHaveCount(1);
});

test("a press low on the end card's tilted edge stays with the end card after it lifts", async ({ page }) => {
  await load(page, 1440, 900, "closed", 15, 2, "no-preference", 0, 0, stateWithLandsSpent(15));
  await page.waitForTimeout(1500);
  // Both points show the end card before it lifts: one well inside and higher,
  // one low and just inside its tilted left edge.
  const points = await page.evaluate(() => {
    const cards = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-card]"));
    const end = cards[cards.length - 1];
    const layer = end.closest<HTMLElement>("[data-hand-peek]")!;
    const uprightLeft = layer.getBoundingClientRect().left + end.offsetLeft;
    const barTop = document.querySelector("[data-player-bar-layout]")!.getBoundingClientRect().top;
    const owns = (x: number, y: number) => document.elementFromPoint(x, y)?.closest("[data-hand-card]") === end;
    let edge = uprightLeft - 30;
    while (edge < uprightLeft + end.offsetWidth && !owns(edge, barTop - 4)) edge += 1;
    const press = { x: edge + 3, y: barTop - 4 };
    const rest = { x: uprightLeft + 40, y: barTop - 50 };
    return owns(press.x, press.y) && owns(rest.x, rest.y)
      ? { press, rest, id: end.getAttribute("data-object-id") }
      : null;
  });
  expect(points).not.toBeNull();

  await page.mouse.move(points!.rest.x, points!.rest.y);
  await expect(page.locator("[data-hand-hold-patch]")).toHaveCount(1);
  await page.mouse.move(points!.press.x, points!.press.y);
  await page.mouse.down();
  await page.mouse.up();

  await expect(page.locator(`[data-hand-card][data-object-id="${points!.id}"] .hand-fan-glow`)).toHaveCount(1);
  await expect(page.locator(".hand-fan-glow")).toHaveCount(1);
});
