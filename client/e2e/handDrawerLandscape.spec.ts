// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// The full-hand drawer slides up from below the screen and focuses its Close
// button on the way. On a phone held sideways that focus scrolled the board
// under the drawer, leaving Close above the screen with no way to shut it.
// The same open and close must hold upright and with a mouse.
// Real WASM adapter and the shipped Load Game State UI; printed card text only.

const contract: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
const native = (contract as { data: { state: { players: Record<string, unknown>[] } & Record<string, unknown> } }).data.state;
const playerDefaults = native.players[0];

const printed = (name: string, core_types: string[], subtypes: string[], oracle_text: string) => ({
  name, mana_cost: { type: "NoCost" }, card_type: { supertypes: ["Basic"], core_types, subtypes },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
});
const database: Record<string, ReturnType<typeof printed>> = {
  island: printed("Island", ["Land"], ["Island"], "({T}: Add {U}.)"),
  forest: printed("Forest", ["Land"], ["Forest"], "({T}: Add {G}.)"),
};
const HAND = ["island", "forest", "island", "forest", "island", "forest", "island"];

function handObject(id: number, owner: number, key: string) {
  const c = database[key];
  return {
    id, card_id: id, owner, controller: owner, zone: "Hand", tapped: false, face_down: false, flipped: false, transformed: false,
    damage_marked: 0, dealt_deathtouch_damage: false, attached_to: null, attachments: [], counters: {},
    name: c.name, base_name: c.name, power: null, toughness: null, base_power: null, base_toughness: null, loyalty: null,
    card_types: c.card_type, base_card_types: c.card_type, mana_cost: c.mana_cost, base_mana_cost: c.mana_cost,
    keywords: [], abilities: [], trigger_definitions: [], replacement_definitions: [], static_definitions: [], color: [],
    base_keywords: [], base_color: [], base_abilities: [], base_trigger_definitions: [], base_replacement_definitions: [],
    base_static_definitions: [], timestamp: id, entered_battlefield_turn: null,
  };
}

function handState(seats: number) {
  const objects: Record<number, ReturnType<typeof handObject>> = {};
  const hands: number[][] = [];
  let next = 1;
  for (let seat = 0; seat < seats; seat++) {
    hands[seat] = [];
    for (const key of HAND) {
      objects[next] = handObject(next, seat, key);
      hands[seat].push(next++);
    }
  }
  const ffa = seats > 2;
  return {
    ...native, rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    format_config: { ...(native.format_config as object), format: ffa ? "FreeForAll" : "Standard", starting_life: ffa ? 40 : 20,
      min_players: 2, max_players: seats, team_based: false },
    players: Array.from({ length: seats }, (_, id) => ({ ...playerDefaults, id, life: ffa ? 40 : 20, library: [], hand: hands[id], graveyard: [] })),
    seat_order: Array.from({ length: seats }, (_, id) => id), objects, battlefield: [], stack: [], exile: [], command_zone: [],
    next_object_id: next, priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

async function loadHand(page: Page, seats: number) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", multiplayerSplitLayoutNudgeDismissed: true,
        masterVolume: 0, sfxVolume: 0, musicVolume: 0, boardBackground: "none", nativeEngineEnabled: false,
      },
    }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(handState(seats)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  // Sandbox tooltips can sit over the hand; dismiss whatever is there.
  // They appear one after another, so give each a moment to show before looking for the next.
  for (let i = 0; i < 5; i++) {
    await page.waitForTimeout(400);
    await page.getByRole("button", { name: "Dismiss", exact: true }).click({ timeout: 1000 }).catch(() => undefined);
  }
}

/** The scrollTop of the board's clipping containers, which a player cannot scroll back. */
const boardScroll = (page: Page) =>
  page.locator(".overflow-hidden.contain-paint").evaluateAll((boards) => boards.map((board) => board.scrollTop));

const SCREENS = [
  { name: "phone landscape", viewport: { width: 844, height: 390 }, hasTouch: true, isMobile: true },
  { name: "phone portrait", viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true },
  { name: "desktop", viewport: { width: 1024, height: 768 }, hasTouch: false, isMobile: false },
];

for (const { name, viewport, hasTouch, isMobile } of SCREENS) {
  for (const seats of [2, 4]) {
    test.describe(`${seats} players, ${name}`, () => {
      test.use({ viewport, hasTouch, isMobile });

      test("the full-hand drawer opens on screen and closes", async ({ page }) => {
        await loadHand(page, seats);
        const open = page.getByRole("button", { name: /^View full hand/ }).first();
        const dialog = page.getByRole("dialog");
        const close = dialog.getByRole("button", { name: "Close", exact: true });
        const press = (target: typeof open) => (hasTouch ? target.tap() : target.click());
        // Twice: a board left scrolled by the first opening would show on the second.
        for (let round = 0; round < 2; round++) {
          await press(open);
          await expect(close).toBeFocused();
          // The drawer has stopped sliding once its panel reaches the top of the screen or passes it.
          await expect.poll(async () => (await dialog.boundingBox())?.y).toBeLessThanOrEqual(0);
          // Asserted before the press, which would scroll Close into view by itself.
          const scrolls = await boardScroll(page);
          expect(scrolls.length).toBeGreaterThan(0);
          expect(scrolls).toEqual(scrolls.map(() => 0));
          await expect(close).toBeInViewport({ ratio: 1 });
          expect((await dialog.boundingBox())?.y).toBe(0);
          await press(close);
          await expect(dialog).toHaveCount(0);
        }
      });
    });
  }
}

test.describe("keyboard", () => {
  test.use({ viewport: { width: 1024, height: 768 } });

  test("Enter opens the drawer on Close, Escape returns focus to the opener", async ({ page }) => {
    await loadHand(page, 2);
    const open = page.getByRole("button", { name: /^View full hand/ }).first();
    await open.focus();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("dialog").getByRole("button", { name: "Close", exact: true })).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(open).toBeFocused();
  });
});
