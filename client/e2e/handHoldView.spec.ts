// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// A finger or pen held on a hand-fan card shows that card large at the BOTTOM
// of the screen, over the card held, and closes when it lifts — at every breakpoint and whatever the
// preview-mode preference says. The overlay takes no pointer events and a
// release after the hold must not also tap or cast. Real WASM adapter, printed
// card text only.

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
const thinkTwice = {
  name: "Think Twice",
  mana_cost: cost(1, ["Blue"]),
  card_type: { supertypes: [], core_types: ["Instant"], subtypes: [] },
  keywords: [{ Flashback: { type: "Mana", data: cost(2, ["Blue"]) } }],
};

const database: Record<string, ReturnType<typeof printed>> = {
  "toxic deluge": printed("Toxic Deluge", cost(2, ["Black"]), ["Sorcery"], [], [], "As an additional cost to cast this spell, pay X life.\nAll creatures get -X/-X until end of turn."),
  "lightning bolt": printed("Lightning Bolt", cost(0, ["Red"]), ["Instant"], [], [], "Lightning Bolt deals 3 damage to any target."),
  counterspell: printed("Counterspell", cost(0, ["Blue", "Blue"]), ["Instant"], [], [], "Counter target spell."),
  "giant growth": printed("Giant Growth", cost(0, ["Green"]), ["Instant"], [], [], "Target creature gets +3/+3 until end of turn."),
  "serra angel": printed("Serra Angel", cost(3, ["White", "White"]), ["Creature"], ["Angel"], [], "Flying\nVigilance (Attacking doesn't cause this creature to tap.)", [4, 4]),
  island: printed("Island", noCost, ["Land"], ["Island"], ["Basic"], "({T}: Add {U}.)"),
  forest: printed("Forest", noCost, ["Land"], ["Forest"], ["Basic"], "({T}: Add {G}.)"),
  "think twice": printed("Think Twice", cost(1, ["Blue"]), ["Instant"], [], [], "Draw a card.\nFlashback {2}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)"),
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

/** One graveyard flashback card the engine lets seat 0 cast, plus Islands to pay
 *  for it. The wing is the fan's `data-zone-fan-card` surface. */
function wingState(seats: number) {
  const state = handState(seats);
  const next = state.next_object_id;
  const graveyardId = next;
  const islands = [next + 1, next + 2, next + 3];
  const base = state.objects[1];
  const tapForBlue = [{ kind: "Activated", effect: { type: "Mana", produced: { type: "Fixed", colors: ["Blue"] } }, cost: { type: "Tap" }, is_mana_ability: true }];
  const landTypes = { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Island"] };
  const object = (id: number, zone: string, fields: Record<string, unknown>) => ({
    ...base, id, card_id: id, owner: 0, controller: 0, zone, timestamp: id, ...fields,
  }) as unknown as typeof base;
  const graveyard = object(graveyardId, "Graveyard", {
    name: thinkTwice.name, base_name: thinkTwice.name,
    card_types: thinkTwice.card_type, base_card_types: thinkTwice.card_type,
    mana_cost: thinkTwice.mana_cost, base_mana_cost: thinkTwice.mana_cost,
    keywords: thinkTwice.keywords, base_keywords: thinkTwice.keywords,
  });
  const battlefield = islands.map((id) => object(id, "Battlefield", {
    name: "Island", base_name: "Island", card_types: landTypes, base_card_types: landTypes,
    mana_cost: noCost, base_mana_cost: noCost, keywords: [], base_keywords: [],
    abilities: tapForBlue, base_abilities: tapForBlue, entered_battlefield_turn: 0,
  }));
  return {
    ...state,
    objects: { ...state.objects, [graveyardId]: graveyard, ...Object.fromEntries(battlefield.map((card) => [card.id, card])) },
    battlefield: islands,
    next_object_id: next + 4,
    players: state.players.map((player, seat) => seat === 0 ? { ...player, graveyard: [graveyardId] } : player),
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
  return {
    ...native, rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    format_config: { ...(native.format_config as object), format: "Standard", starting_life: 20, min_players: 2, max_players: 2, team_based: false },
    players: Array.from({ length: seats }, (_, id) => ({ ...playerDefaults, id, life: 20, library: [], hand: hands[id], graveyard: [] })),
    seat_order: Array.from({ length: seats }, (_, id) => id), objects, battlefield: [], stack: [], exile: [], command_zone: [],
    next_object_id: next, priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

async function loadHand(page: Page, state: unknown = handState(2)) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  // These cards have no art. In "side" mode such a card keeps the pop-up that
  // carries its rules text, so the centred view is checked in "follow" mode (the
  // unit tests cover "side" with art).
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier: 0,
        masterVolume: 0, sfxVolume: 0, musicVolume: 0, cardPreviewMode: "follow", boardBackground: "none", nativeEngineEnabled: false,
      },
    }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  // Sandbox tooltips can sit over the hand; dismiss whatever is there.
  for (let i = 0; i < 5; i++) {
    await page.waitForTimeout(400);
    await page.getByRole("button", { name: "Dismiss", exact: true }).click({ timeout: 1000 }).catch(() => undefined);
  }
  await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length);
}

/** A point that really lands on a hand card (not on an overlay laid over the hand). */
function handPoint(page: Page) {
  return page.evaluate(() => {
    const cards = Array.from(document.querySelectorAll("[data-hand-card]"));
    for (const [idx, c] of cards.entries()) {
      const r = c.getBoundingClientRect();
      for (let fy = 0.15; fy <= 0.9; fy += 0.1) for (let fx = 0.25; fx <= 0.75; fx += 0.1) {
        const x = r.left + r.width * fx, y = r.top + r.height * fy;
        if (x < 0 || y < 0 || x > innerWidth - 1 || y > innerHeight - 1) continue;
        const e = document.elementFromPoint(x, y);
        if (e && e.closest("[data-player-hand]") && e.closest("[data-hand-card]")) return { idx, x, y };
      }
    }
    return null;
  });
}

/** The held card's face box and whether anything above the finger takes events. */
function heldCard(page: Page, x: number, y: number) {
  return page.evaluate(([px, py]) => {
    const preview = document.querySelector<HTMLElement>("[data-card-preview]");
    const face = preview?.querySelector<HTMLElement>("[data-preview-face]");
    if (!preview || !face) return null;
    const r = face.getBoundingClientRect();
    return {
      cx: r.left + r.width / 2,
      cy: r.top + r.height / 2,
      width: r.width,
      height: r.height,
      vw: innerWidth,
      vh: innerHeight,
      // The whole preview, with the hint line under the face.
      bottom: preview.getBoundingClientRect().bottom,
      previewPointerEvents: getComputedStyle(preview).pointerEvents,
      fingerTaken: document.elementFromPoint(px, py)?.closest("[data-card-preview]") != null,
    };
  }, [x, y]);
}

const screens = [
  { name: "phone portrait", width: 390, height: 844, fraction: 0.56 },
  { name: "phone landscape", width: 844, height: 390, fraction: 0.86 },
  { name: "touch tablet portrait", width: 820, height: 1180, fraction: 0.42 },
  { name: "touch tablet landscape", width: 1180, height: 820, fraction: 0.7 },
];

for (const screen of screens) {
  test.describe(`${screen.name} ${screen.width}x${screen.height}`, () => {
    test.use({ viewport: { width: screen.width, height: screen.height }, hasTouch: true, isMobile: screen.width < 1024 });

    test("a finger hold opens the card at the bottom, sized to the viewport, and closes on lift", async ({ page }) => {
      await loadHand(page);
      await expect.poll(() => handPoint(page)).not.toBeNull();
      const at = await handPoint(page);
      const cdp = await page.context().newCDPSession(page);
      // Where the held card stands before the finger touches it.
      const origin = await page.evaluateHandle(([x, y]) => document.elementFromPoint(x, y)!.closest("[data-hand-card]")!, [at!.x, at!.y])
        .then((card) => card.evaluate((card) => {
          const rect = card.getBoundingClientRect();
          const log = getComputedStyle(card).getPropertyValue("--game-log-width").trim();
          const logPx = (Number.parseFloat(log) || 0)
            * (log.endsWith("rem") ? Number.parseFloat(getComputedStyle(document.documentElement).fontSize) : 1);
          return { centerX: rect.left + rect.width / 2, boardRight: innerWidth - logPx };
        }));

      await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: at!.x, y: at!.y }] });
      // Wait for the HOLD, not merely any preview: a hybrid touch surface can
      // open a docked hover preview before 500 ms.
      await expect.poll(() => page.evaluate(() => {
        const preview = document.querySelector<HTMLElement>("[data-card-preview]");
        return preview?.style.bottom === "0px" ? 1 : 0;
      }), { timeout: 10_000 }).toBe(1);

      // It grows out of the hand card: measure once it has reached its size.
      const longEdge = screen.height * screen.fraction * 0.85;
      await expect.poll(async () => Math.abs(((await heldCard(page, at!.x, at!.y))?.height ?? 0) - longEdge))
        .toBeLessThanOrEqual(2);
      const held = await heldCard(page, at!.x, at!.y);
      expect(held).not.toBeNull();
      // Over the held card and on the screen's bottom edge (the safe-area insets
      // are zero in the test viewport).
      const left = Math.max(16, Math.min(origin.centerX - held!.width / 2, origin.boardRight - held!.width - 16));
      expect(Math.abs(held!.cx - (left + held!.width / 2))).toBeLessThanOrEqual(2);
      expect(Math.abs(held!.bottom - held!.vh)).toBeLessThanOrEqual(2);
      // The long edge is 85% of the viewport fraction; the short edge keeps the 5:7 card ratio.
      const long = held!.vh * screen.fraction * 0.85;
      expect(Math.abs(held!.height - long)).toBeLessThanOrEqual(2);
      expect(Math.abs(held!.width - (long * 5) / 7)).toBeLessThanOrEqual(2);
      // Non-blocking: the finger still owns the fan beneath the overlay.
      expect(held!.previewPointerEvents).toBe("none");
      expect(held!.fingerTaken).toBe(false);

      await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      // Park the pointer off the fan so a hybrid surface's lingering :hover
      // cannot re-open a hover preview while the lift is asserted.
      await page.mouse.move(2, 2);
      await expect.poll(() => page.locator("[data-card-preview]").count(), { timeout: 10_000 }).toBe(0);
      // The release did not also tap or cast: the hand is untouched.
      await expect(page.locator("[data-hand-card]")).toHaveCount(HAND.length);
    });
  });
}

test.describe("castable graveyard wing", () => {
  test.use({ viewport: { width: 820, height: 1180 }, hasTouch: true, isMobile: true });

  test("a hold on a castable wing closes on lift without any further input", { tag: "@smoke" }, async ({ page }) => {
    await loadHand(page, wingState(2));
    const wing = page.locator('[data-zone-fan-card="Graveyard"]');
    await expect(wing).toHaveCount(1);
    // A point the wing itself paints, clear of any hand card it overlaps.
    const at = await page.evaluate(() => {
      const card = document.querySelector<HTMLElement>('[data-zone-fan-card="Graveyard"]');
      if (!card) return null;
      const rect = card.getBoundingClientRect();
      for (let fy = 0.2; fy <= 0.8; fy += 0.1) for (let fx = 0.3; fx <= 0.7; fx += 0.1) {
        const x = rect.left + rect.width * fx;
        const y = rect.top + rect.height * fy;
        if (document.elementFromPoint(x, y)?.closest("[data-zone-fan-card]") === card) return { x, y };
      }
      return null;
    });
    expect(at).not.toBeNull();

    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [at!] });
    // The card here has no art, so the wing's hold may present as the old modal
    // rather than the centred hold; either way the long press owns it.
    await expect(page.locator("[data-card-preview]").first()).toBeVisible({ timeout: 10_000 });

    await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    // The lift alone closes it: no mouse move, no second tap.
    await expect.poll(() => page.locator("[data-card-preview]").count(), { timeout: 10_000 }).toBe(0);
  });
});
