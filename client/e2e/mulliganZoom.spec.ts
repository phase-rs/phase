// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// The opening hand's cards sit in the Hand zone, so their zoom was keyed like the
// hand fan's: one preview reused across cards, which came back from its exit
// invisible. Every card hovered on the mulligan screen must show its zoom.
// Real WASM adapter and the shipped Load Game State UI; printed card text only.

const contract: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
const native = (contract as { data: { state: { players: Record<string, unknown>[] } & Record<string, unknown> } }).data.state;
const playerDefaults = native.players[0];

const cost = (generic: number, shards: string[]) => ({ type: "Cost", generic, shards });
const noCost = { type: "NoCost" };
const printed = (name: string, mana_cost: unknown, core_types: string[], subtypes: string[], supertypes: string[],
  oracle_text: string | null, pt: [number, number] | null = null) => ({
  name, mana_cost, card_type: { supertypes, core_types, subtypes },
  power: pt ? { type: "Fixed", value: pt[0] } : null, toughness: pt ? { type: "Fixed", value: pt[1] } : null,
  loyalty: null, defense: null, oracle_text, abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
});
const database: Record<string, ReturnType<typeof printed>> = {
  "toxic deluge": printed("Toxic Deluge", cost(2, ["Black"]), ["Sorcery"], [], [], "As an additional cost to cast this spell, pay X life.\nAll creatures get -X/-X until end of turn."),
  "lightning bolt": printed("Lightning Bolt", cost(0, ["Red"]), ["Instant"], [], [], "Lightning Bolt deals 3 damage to any target."),
  counterspell: printed("Counterspell", cost(0, ["Blue", "Blue"]), ["Instant"], [], [], "Counter target spell."),
  "giant growth": printed("Giant Growth", cost(0, ["Green"]), ["Instant"], [], [], "Target creature gets +3/+3 until end of turn."),
  "serra angel": printed("Serra Angel", cost(3, ["White", "White"]), ["Creature"], ["Angel"], [], "Flying\nVigilance (Attacking doesn't cause this creature to tap.)", [4, 4]),
  island: printed("Island", noCost, ["Land"], ["Island"], ["Basic"], "({T}: Add {U}.)"),
  forest: printed("Forest", noCost, ["Land"], ["Forest"], ["Basic"], "({T}: Add {G}.)"),
};
const HAND = ["toxic deluge", "lightning bolt", "counterspell", "giant growth", "serra angel", "island", "forest"];

function handObject(id: number, owner: number, key: string) {
  const c = database[key];
  const p = c.power?.value ?? null, t = c.toughness?.value ?? null;
  return {
    id, card_id: id, owner, controller: owner, zone: "Hand", tapped: false, face_down: false, flipped: false, transformed: false,
    damage_marked: 0, dealt_deathtouch_damage: false, attached_to: null, attachments: [], counters: {},
    name: c.name, base_name: c.name, power: p, toughness: t, base_power: p, base_toughness: t, loyalty: null,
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
    for (const key of seat === 0 ? HAND : ["island", "forest", "island"]) {
      objects[next] = handObject(next, seat, key);
      hands[seat].push(next++);
    }
  }
  const ffa = seats > 2;
  return {
    ...native, rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    format_config: { ...(native.format_config as object), format: ffa ? "FreeForAll" : "Standard", starting_life: ffa ? 40 : 20,
      min_players: 2, max_players: Math.max(seats, 2), team_based: false },
    players: Array.from({ length: seats }, (_, id) => ({ ...playerDefaults, id, life: ffa ? 40 : 20, library: [], hand: hands[id], graveyard: [] })),
    seat_order: Array.from({ length: seats }, (_, id) => id), objects, battlefield: [], stack: [], exile: [], command_zone: [],
    next_object_id: next, priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

async function loadMulligan(page: Page, seats: number, speed = 1) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((animationSpeedMultiplier) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier,
        masterVolume: 0, sfxVolume: 0, musicVolume: 0, cardPreviewMode: "follow", boardBackground: "none", nativeEngineEnabled: false,
      },
    }));
  }, speed);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  const mulligan = {
    ...handState(seats), turn_number: 0,
    waiting_for: { type: "MulliganDecision", data: {
      pending: [{ player: 0, mulligan_count: 0, phase: { type: "Declare" } }], free_first_mulligan: seats > 2,
    } },
  };
  await page.getByRole("textbox").fill(JSON.stringify(mulligan));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByRole("button", { name: "Keep Hand" })).toBeVisible();
}

/** Effective opacity of every zoom on screen, as the product up the ancestor chain. */
const zooms = (page: Page) => page.evaluate(() =>
  Array.from(document.querySelectorAll("[data-card-preview]")).map((zoom) => {
    let opacity = 1;
    for (let n: Element | null = zoom; n; n = n.parentElement) opacity *= Number(getComputedStyle(n).opacity);
    return opacity;
  }));

/** Centres of the mulligan screen's cards, left to right, once they have stopped dealing in. */
async function cardCentres(page: Page) {
  const cards = page.locator('[class*="40vh,360px"]');
  await expect(cards.first()).toBeVisible();
  const read = async () => {
    const boxes = [];
    for (const card of await cards.all()) {
      const box = await card.boundingBox();
      if (box) boxes.push({ x: Math.round(box.x + box.width / 2), y: Math.round(box.y + box.height / 2) });
    }
    return boxes;
  };
  let last = "";
  await expect.poll(async () => {
    const now = JSON.stringify(await read());
    const still = now === last;
    last = now;
    return still;
  }, { intervals: [500] }).toBe(true);
  return read();
}

for (const seats of [2, 4]) {
  test.describe(`${seats} players, mulligan screen`, () => {
    test.use({ viewport: { width: 1920, height: 1080 } });

    test("sliding from card to card keeps the zoom visible", async ({ page }) => {
      await loadMulligan(page, seats);
      const centres = await cardCentres(page);
      expect(centres.length).toBe(HAND.length);
      await page.mouse.move(centres[0].x, centres[0].y);
      await expect.poll(() => zooms(page)).toEqual([1]);
      for (const { x, y } of centres.slice(1, 5)) {
        await page.mouse.move(x, y, { steps: 12 });
        // Long enough for the previous zoom to finish leaving.
        await page.waitForTimeout(900);
        await expect.poll(() => zooms(page)).toEqual([1]);
      }
    });

    test("returning to a card while its zoom is leaving shows the zoom again", async ({ page }) => {
      // The exit is stretched (speed 8: about 1.2 s) so the pointer can come back during it.
      await loadMulligan(page, seats, 8);
      const [first] = await cardCentres(page);
      await page.mouse.move(first.x, first.y);
      await expect.poll(() => zooms(page), { timeout: 20_000 }).toEqual([1]);
      await page.mouse.move(960, 20);
      await page.waitForFunction(() => {
        const zoom = document.querySelector("[data-card-preview]");
        const opacity = zoom ? Number(getComputedStyle(zoom).opacity) : 1;
        return opacity > 0.1 && opacity < 0.9;
      }, undefined, { polling: "raf" });
      await page.mouse.move(first.x, first.y);
      await page.waitForTimeout(3000);
      await expect.poll(() => zooms(page), { timeout: 20_000 }).toEqual([1]);
    });
  });
}
