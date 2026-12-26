// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
// Player 0 casts Act of Treason on player 1's Grizzly Bears in their main phase.
// The landing tile must still take a click while the copy is in flight. The
// joined game's WebSocket adapter, remote-update queue, board and
// ControlCrossLayer play the change from the server frames Playwright sends.
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { openOnlineFixture } from "./onlineGameFixture";

const CARD = 101;
const TREASON = 102;
const { data: { state: nativeState } } = JSON.parse(
  readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"),
) as { data: { state: Record<string, unknown> & { players: { id: number }[] } } };
const nativeObject = JSON.parse(
  readFileSync(new URL("../../fixtures/adapter-contract/game_object.json", import.meta.url), "utf8"),
) as Record<string, unknown>;

const creature = { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] };
const manaCost = { type: "Cost", generic: 1, shards: ["Green"] };
const sorcery = { supertypes: [], core_types: ["Sorcery"], subtypes: [] };
const treasonCost = { type: "Cost", generic: 2, shards: ["Red"] };
const database = {
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: manaCost, card_type: creature, oracle_text: null,
    power: "2", toughness: "2", loyalty: null, defense: null,
    abilities: [], triggers: [], replacements: [], static_abilities: [], keywords: [],
  },
  "act of treason": {
    name: "Act of Treason", mana_cost: treasonCost, card_type: sorcery,
    // crates/engine/tests/integration/zilortha_lethal_damage_by_power.rs
    oracle_text: "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)",
    power: null, toughness: null, loyalty: null, defense: null,
    abilities: [], triggers: [], replacements: [], static_abilities: [], keywords: [],
  },
};

function boardState(treasonResolved: boolean) {
  return {
    ...nativeState,
    rng_seed: 1, turn_number: 2, active_player: 0, phase: "PreCombatMain",
    seat_order: [0, 1],
    players: nativeState.players.map((player) => player.id === 0 ? {
      ...player,
      hand: treasonResolved ? [] : [TREASON],
      graveyard: treasonResolved ? [TREASON] : [],
      mana_pool: { mana: treasonResolved ? [] : [1, 2, 3].map((pip_id) => ({
        color: "Red", pip_id, source_id: 0, snow: false, restrictions: [],
      })) },
    } : player),
    objects: {
      [CARD]: {
        ...nativeObject, id: CARD, card_id: CARD, owner: 1, base_controller: 1,
        controller: treasonResolved ? 0 : 1, zone: "Battlefield", tapped: false,
        name: "Grizzly Bears", base_name: "Grizzly Bears",
        keywords: treasonResolved ? ["Haste"] : [], base_keywords: [],
        color: ["Green"], base_color: ["Green"],
        power: 2, toughness: 2, base_power: 2, base_toughness: 2,
        card_types: creature, base_card_types: creature, mana_cost: manaCost, base_mana_cost: manaCost,
      },
      [TREASON]: {
        ...nativeObject, id: TREASON, card_id: TREASON, owner: 0, controller: 0,
        zone: treasonResolved ? "Graveyard" : "Hand", incarnation: treasonResolved ? 2 : 0,
        name: "Act of Treason", base_name: "Act of Treason", entered_battlefield_turn: null,
        keywords: [], base_keywords: [], color: ["Red"], base_color: ["Red"],
        power: null, toughness: null, base_power: null, base_toughness: null,
        card_types: sorcery, base_card_types: sorcery, mana_cost: treasonCost, base_mana_cost: treasonCost,
      },
    },
    battlefield: [CARD],
    stack: [], exile: [], command_zone: [], next_object_id: 200,
    priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

async function pauseClock(page: Page) {
  await page.clock.pauseAt(await page.evaluate(() => Date.now() + 1_000));
}

test("a press just after take-off keeps the landing tile under the pointer until the click", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.clock.install();
  const { deliver } = await openOnlineFixture(page, boardState(false), {
    database,
    playerCount: 2,
    yourPlayer: 0,
    preferences: {
      animationSpeedMultiplier: 2,
      pacingMultipliers: { effects: 2, combat: 1, banners: 1 },
      battlefieldCardDisplay: "full_card",
    },
  });
  const tile = page.locator(`[data-permanent-card="${CARD}"]`);
  await expect(tile).toBeVisible({ timeout: 30_000 });
  await pauseClock(page);

  await deliver(boardState(true), [
    { type: "ControllerChanged", data: { object_id: CARD, old_controller: 1, new_controller: 0 } },
  ]);

  const copy = page.locator("[data-control-cross]");
  await expect.poll(async () => {
    await page.clock.runFor(16);
    return await copy.count() === 1 && await tile.evaluate((node) => node.style.transform.includes("translate3d"));
  }, { intervals: [20], timeout: 15_000, message: "the flight and the board glide never overlapped" }).toBe(true);
  await expect(tile).toHaveAttribute("data-control-crossing", /^.*$/);

  const box = await tile.boundingBox();
  if (!box) throw new Error("the landing tile has no box on screen");
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await expect(copy).toHaveCount(0);
  await expect(tile).not.toHaveAttribute("data-control-crossing");
  await expect(tile).toHaveAttribute("data-control-still", "");
  await page.clock.runFor(16);
  await page.mouse.up();

  // The pick is the board's own selection ring on the landing tile.
  await expect(tile.locator("[data-card-affordance-highlight]")).toHaveClass(/ring-white/);
  await page.clock.resume();
});

test("the full-card counter badge keeps its height at takeoff", async ({ page }) => {
  const stateWithCounters = (treasonResolved: boolean) => {
    const state = boardState(treasonResolved);
    // Player 1 chose Khans for Citadel Siege, which put two +1/+1 counters on the Bears at their last combat.
    return {
      ...state,
      turn_number: 6,
      objects: {
        ...state.objects,
        [CARD]: { ...state.objects[CARD], counters: { P1P1: 2 }, power: 4, toughness: 4 },
      },
      derived: { counter_display: { [CARD]: { pills: [{ counter: "P1P1", count: 2 }] } } },
    };
  };

  await page.setViewportSize({ width: 1280, height: 800 });
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.clock.install();
  const { deliver } = await openOnlineFixture(page, stateWithCounters(false), {
    database,
    playerCount: 2,
    yourPlayer: 0,
    preferences: {
      animationSpeedMultiplier: 2,
      pacingMultipliers: { effects: 2, combat: 1, banners: 1 },
      battlefieldCardDisplay: "full_card",
    },
  });

  const liveTile = `[data-permanent-card="${CARD}"]:not([data-seat-hold] *)`;
  const badgeText = /\+1\/\+1 x2/;
  const sourceBadge = page.getByTestId("player-area-1").locator(liveTile)
    .locator("span.bg-green-600").filter({ hasText: badgeText });
  await expect(sourceBadge).toBeVisible({ timeout: 30_000 });
  await page.evaluate(async () => { await document.fonts.ready; });
  await pauseClock(page);
  const boardHeight = await sourceBadge.evaluate((badge) => badge.getBoundingClientRect().height);
  expect(boardHeight).toBeGreaterThan(0);

  // Keep the source picture in the first flight frame even if the landing tile is ready to paint.
  const deferLandingPicture = await page.addStyleTag({
    content: `[data-testid="player-area-0"] ${liveTile} { opacity: 0 !important; }`,
  });
  try {
    deliver(stateWithCounters(true), [
      { type: "ControllerChanged", data: { object_id: CARD, old_controller: 1, new_controller: 0 } },
    ]);
    const picture = page.locator(`[data-control-cross="${CARD}"] [data-control-picture]`);
    await expect.poll(async () => {
      await page.clock.runFor(16);
      return await picture.count();
    }, { intervals: [20], timeout: 15_000 }).toBe(1);

    const flightBadge = picture.locator("span.bg-green-600").filter({ hasText: badgeText });
    const flightHeight = await flightBadge.evaluate((badge) => badge.getBoundingClientRect().height);
    expect(Math.abs(flightHeight - boardHeight), `board ${boardHeight}px, flight ${flightHeight}px`).toBeLessThanOrEqual(1);
  } finally {
    await deferLandingPicture.evaluate((style) => style.parentNode?.removeChild(style));
    await page.clock.resume();
  }
});
