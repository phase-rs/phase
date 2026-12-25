// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// A drawn card flies to the slot the hand gives it once the draw commits. The
// flight aims before that commit, so the slot is predicted: this compares the
// prediction with the real card, in a real browser and through a real draw step.

const contract: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
const native = (contract as { data: { state: { players: Record<string, unknown>[] } & Record<string, unknown> } }).data.state;

const forest = {
  name: "Forest", mana_cost: { type: "NoCost" },
  card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
};

const LIBRARY = 10;

function drawState(handSize: number, active: number, seats: number) {
  const objects: Record<number, unknown> = {};
  let next = 1;
  const add = (owner: number, zone: string) => {
    const id = next++;
    objects[id] = {
      id, card_id: id, owner, controller: owner, zone, tapped: false, face_down: false, flipped: false,
      transformed: false, damage_marked: 0, dealt_deathtouch_damage: false, attached_to: null, attachments: [],
      counters: {}, name: forest.name, base_name: forest.name, power: null, toughness: null, loyalty: null,
      card_types: forest.card_type, base_card_types: forest.card_type, mana_cost: forest.mana_cost,
      base_mana_cost: forest.mana_cost, keywords: [], abilities: [], trigger_definitions: [],
      replacement_definitions: [], static_definitions: [], color: [], base_power: null, base_toughness: null,
      base_keywords: [], base_color: [], timestamp: id, entered_battlefield_turn: null,
    };
    return id;
  };
  const players = Array.from({ length: seats }, (_, id) => ({
    ...native.players[0], id,
    hand: Array.from({ length: id === active ? handSize : 2 }, () => add(id, "Hand")),
    library: Array.from({ length: LIBRARY }, () => add(id, "Library")),
    graveyard: [],
  }));
  return {
    ...native, rng_seed: 1, turn_number: 3 + active, active_player: active, phase: "Upkeep",
    players, seat_order: players.map(({ id }) => id), objects, battlefield: [], stack: [], exile: [], command_zone: [],
    ...(seats > 2 && {
      format_config: {
        ...(native.format_config as object), format: "FreeForAll", min_players: 2, max_players: seats, team_based: false,
      },
    }),
    next_object_id: next, priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

interface Box { left: number; top: number; width: number; height: number }
interface TrailPoint extends Box { at: number }
interface Flight {
  /** The last place the flight painted before it handed over to the hand card. */
  parked: Box;
  /** The slot the flight was last aiming at before the hand committed the card. */
  aimed: Box;
  /** Whether the hand's row was still gliding sideways when that slot was first predicted. */
  gliding: boolean;
}

/** Records every flight from inside the page's own frames. */
async function recordFlights(page: Page, handCard: string, count: number) {
  await page.evaluate(({ handCard, count }) => {
    const seen: { parked?: unknown; trail: TrailPoint[] } = { trail: [] };
    let aimed: unknown;
    let gliding: boolean | undefined;
    Object.assign(window, { drawFlight: seen });
    // The slot it predicts, while the hand still shows the old count. Read as it is written, not once a
    // frame: a slow page can commit the hand before it has painted the flight at all.
    new MutationObserver(() => {
      const aim = document.querySelector("[data-hand-draw-flight]")?.getAttribute("data-draw-aim");
      if (aim == null || document.querySelectorAll(handCard).length !== count) return;
      const [left, top, width, height] = aim.split(",").map(Number);
      aimed = { left, top, width, height };
      gliding ??= (document.querySelector('[data-flex-zone="playerHandRow"]')?.getAnimations().length ?? 0) > 0;
    }).observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-draw-aim"] });
    const sample = () => {
      const flight = document.querySelector<HTMLElement>("[data-hand-draw-flight]");
      // The flight keeps easing toward its slot after the hand commits, so its last painted place is
      // the one just before it hands over, not the one at the commit.
      if (flight && getComputedStyle(flight).visibility === "visible") {
        const { left, top, width, height } = flight.getBoundingClientRect();
        seen.trail.push({ at: performance.now(), left, top, width, height });
        seen.parked = { parked: { left, top, width, height }, aimed, gliding };
      }
      requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
  }, { handCard, count });
}

/** The consecutive-frame displacements of the flight's painted box, split at the hand's raise toggle. */
function flightSteps(trail: readonly TrailPoint[], toggleAt: number) {
  const before: number[] = [];
  const after: number[] = [];
  for (let i = 1; i < trail.length; i++) {
    const step = Math.hypot(trail[i].left - trail[i - 1].left, trail[i].top - trail[i - 1].top);
    (trail[i].at < toggleAt ? before : after).push(step);
  }
  return { before, after };
}

const island = {
  ...forest, name: "Island", card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Island"] }, oracle_text: "({T}: Add {U}.)",
  abilities: [{ kind: "Activated", effect: { type: "Mana", produced: { type: "Fixed", colors: ["Blue"] } }, cost: { type: "Tap" }, is_mana_ability: true }],
};
const reachThroughMists = {
  ...forest, name: "Reach Through Mists", mana_cost: { type: "Cost", generic: 0, shards: ["Blue"] },
  card_type: { supertypes: [], core_types: ["Instant"], subtypes: ["Arcane"] }, oracle_text: "Draw a card.",
  abilities: [{ kind: "Spell", effect: { type: "Draw", count: { type: "Fixed", value: 1 }, target: { type: "Controller" } }, description: "Draw a card." }],
};

/** The main phase of the first seat, with Reach Through Mists in hand and an Island to cast it with. */
function spellState(handSize: number, seats: number) {
  const state = drawState(handSize, 0, seats);
  const become = (id: number, card: typeof island | typeof reachThroughMists, zone: string) => {
    state.objects[id] = {
      ...(state.objects[id] as object), zone, name: card.name, base_name: card.name, card_types: card.card_type, base_card_types: card.card_type,
      mana_cost: card.mana_cost, base_mana_cost: card.mana_cost, abilities: card.abilities, base_abilities: card.abilities,
    };
  };
  const [player] = state.players;
  const land = player.library[player.library.length - 1];
  player.library = player.library.slice(0, -1);
  become(player.hand[0], reachThroughMists, "Hand");
  become(land, island, "Battlefield");
  return { ...state, phase: "PreCombatMain", battlefield: [land] };
}

async function load(
  page: Page, handSize: number, active: number, preferences: Record<string, unknown> = {}, seats = 2,
  state: object = drawState(handSize, active, seats),
) {
  await page.route("**/card-data.json", (route) => route.fulfill({
    json: { forest, island, "reach through mists": reachThroughMists },
  }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((preferences) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", priorityPassingMode: "FullControl", dismissedFlowHelpNudge: true,
        dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
        multiplayerSplitLayoutNudgeDismissed: true, masterVolume: 0, sfxVolume: 0,
        musicVolume: 0, boardBackground: "none", nativeEngineEnabled: false, animationSpeedMultiplier: 1,
        cardAnimationStyle: "classic",
        logPanelLastChoice: "closed", ...preferences,
      },
    }));
  }, preferences);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await page.mouse.move(10, 10);
}

/** Pass priority until the active seat has drawn for the turn, and return its flight and settled card. */
async function drawForTurn(
  page: Page, handCard: string, count: number, during?: () => Promise<void>, before?: () => Promise<void>,
) {
  // An empty hand already matches on the menu: wait for the player's priority.
  await expect(page.getByRole("button", { name: /^(Pass Priority|Go to )/ })).toBeEnabled();
  await expect(page.locator(handCard)).toHaveCount(count);
  await recordFlights(page, handCard, count);
  await before?.();
  await page.keyboard.press("Space");
  // Something the player does while the card is in the air (raise or lower the hand).
  await during?.();
  await expect(page.locator(handCard)).toHaveCount(count + 1);
  await expect(page.locator("[data-hand-draw-flight]")).toHaveCount(0);
  const card = page.locator(`${handCard} >> nth=${count}`);
  const face = card.locator("xpath=descendant-or-self::*[@data-draw-hand-card]").first();
  await expect(card).toBeVisible();
  // A slow page can read the same box twice within one frame of a glide, so the glide itself must be over.
  await expect.poll(() => page.evaluate(() =>
    document.querySelector('[data-flex-zone="playerHandRow"]')?.getAnimations().length ?? 0)).toBe(0);
  let last = "";
  await expect.poll(async () => {
    const box = JSON.stringify(await face.boundingBox());
    const still = box === last;
    last = box;
    return still;
  }, { intervals: [250] }).toBe(true);
  const slot = await face.evaluate((node): Box => {
    const { left, top, width, height } = node.getBoundingClientRect();
    return { left, top, width, height };
  });
  const flight = await page.evaluate(() =>
    (window as unknown as { drawFlight: { parked?: Flight } }).drawFlight.parked);
  expect(flight, "the draw flew").toBeDefined();
  return { flight: flight!, slot };
}

function expectSameSlot(parked: Box, slot: Box, tolerance = 1.5) {
  for (const side of ["left", "top", "width", "height"] as const) {
    expect(Math.abs(parked[side] - slot[side]), `${side}: flew to ${parked[side]}, the card rests at ${slot[side]}`)
      .toBeLessThanOrEqual(tolerance);
  }
}

/** Pass priority until the active opponent has drawn for the turn: a face-down card flies to the slot their hand gives it. */
async function opponentDrawForTurn(page: Page, handCard: string, count: number) {
  await expect(page.getByRole("button", { name: /^(Pass Priority|Go to )/ })).toBeEnabled();
  await expect(page.locator(handCard)).toHaveCount(count);
  await recordFlights(page, handCard, count);
  await page.keyboard.press("Space");
  await expect(page.locator(handCard)).toHaveCount(count + 1);
  await expect(page.locator("[data-hand-draw-flight]")).toHaveCount(0);
  const card = page.locator(`${handCard} >> nth=${count}`);
  await expect(card).toBeVisible();
  let last = "";
  await expect.poll(async () => {
    const box = JSON.stringify(await card.boundingBox());
    const still = box === last;
    last = box;
    return still;
  }, { intervals: [250] }).toBe(true);
  const slot = await card.evaluate((node): Box => {
    const { left, top, width, height } = node.getBoundingClientRect();
    return { left, top, width, height };
  });
  const flight = await page.evaluate(() =>
    (window as unknown as { drawFlight: { parked?: Flight } }).drawFlight.parked);
  expect(flight, "the opponent's draw flew").toBeDefined();
  return { flight: flight!, slot };
}

// In a room barely wider than the fan, the slim bar's centring (useBandCentring) pins the fan against the room's edge, and
// the card a draw adds moves that pin by about 2px, which a slot predicted before the commit cannot know. The approved
// bar and hand (6183) measure 2.0px there at both sizes marked 2.5; the flight lands on the live card either way.
const NARROW_ROOM_TOLERANCE = 2.5;
for (const [width, height, hand, preferences, tolerance] of [
  [1366, 1024, 7, {}, NARROW_ROOM_TOLERANCE],
  [1920, 1080, 7, {}, 1.5],
  [1920, 1080, 0, {}, 1.5],
  [1920, 1080, 2, {}, 1.5],
  [1920, 1080, 20, {}, 1.5],
  [1024, 1366, 7, {}, 1.5],
  [3840, 2160, 7, {}, 1.5],
  [1440, 900, 7, { logPanelLastChoice: "open", logDockSide: "left" }, NARROW_ROOM_TOLERANCE],
] as const) {
  const log = "logDockSide" in preferences ? " with the log docked left" : "";
  test(`a draw flies to its own slot in a ${hand}-card hand at ${width}x${height}${log}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await load(page, hand, 0, preferences);
    const { flight, slot } = await drawForTurn(page, "[data-hand-card]", hand);
    // The slot it predicted when the hand committed, then the place it landed.
    expectSameSlot(flight.aimed, slot, tolerance);
    expectSameSlot(flight.parked, slot, tolerance);
  });
}

// A spell that draws goes to the graveyard in the same moment. The piles get wider, so the hand's room gets a new centre:
// the cards must make room and move to it in one movement.
for (const [width, height] of [[1920, 1080], [2560, 1440]] as const) {
  test(`the hand makes room for a spell's draw without its cards turning round at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await load(page, 7, 0, {}, 4, spellState(7, 4));
    const cards = page.locator("[data-hand-card]");
    await expect(cards).toHaveCount(7);
    const shift = () => page.evaluate(() => document.documentElement.style.getPropertyValue("--band-centre-shift"));
    await cards.first().dblclick({ position: { x: 20, y: 30 } });
    await expect(page.locator("[data-stack-entry]")).toHaveCount(1);
    await expect(cards).toHaveCount(6);
    // The hand has closed up behind the played card once nothing in it moves any more.
    let was = "";
    await expect.poll(async () => {
      const now = JSON.stringify(await cards.evaluateAll((all) => all.map((card) => card.getBoundingClientRect().left)));
      const still = now === was;
      was = now;
      return still;
    }, { intervals: [500] }).toBe(true);
    const before = await shift();
    await page.evaluate(() => {
      const paths: Record<string, number[]> = {};
      (window as unknown as { handPaths: Record<string, number[]> }).handPaths = paths;
      const read = () => {
        if (document.querySelector("[data-hand-draw-flight]")) Object.assign(window, { sawDrawFlight: true });
        document.querySelectorAll("[data-hand-card]").forEach((card) => {
          const { left, width } = card.querySelector("[data-hand-card-face]")!.getBoundingClientRect();
          (paths[card.getAttribute("data-object-id")!] ??= []).push(left + width / 2);
        });
      };
      // Behind the frame's own callbacks, so this reads what the frame painted.
      const frame = () => { setTimeout(read); requestAnimationFrame(frame); };
      requestAnimationFrame(frame);
    });
    await page.getByRole("button", { name: "Resolve", exact: true }).click();
    await page.mouse.move(10, 10);
    await expect(cards).toHaveCount(7);
    await expect(page.locator("[data-hand-draw-flight]")).toHaveCount(0);
    // Outlasts the bar's last look at its centre, 0.6 s after the cards moved.
    await page.waitForTimeout(1200);
    expect(await shift(), "the hand has a new centre").not.toBe(before);
    expect(await page.evaluate(() => "sawDrawFlight" in window), "the drawn card flew").toBe(true);
    const ways = await page.evaluate(() => Object.entries((window as unknown as { handPaths: Record<string, number[]> }).handPaths).map(([id, xs]) => ({
      id, places: new Set(xs.map(Math.round)).size, moved: Math.abs(xs[xs.length - 1] - xs[0]), walked: xs.slice(1).reduce((sum, x, i) => sum + Math.abs(x - xs[i]), 0),
    })));
    expect(ways).toHaveLength(7);
    for (const { id, places, moved, walked } of ways) {
      expect(walked - moved, `card ${id} went the long way`).toBeLessThan(5);
      if (moved > 30) expect(places, `card ${id} jumped`).toBeGreaterThan(2);
    }
  });
}

// The organizer button sits in the row. A spell's draw gives the hand a new centre, and the button glides to it.
// (The row's change of width moves it at once, as it did before the cards took the row's glide over.)
for (const [width, height] of [[1920, 1080], [2560, 1440]] as const) {
  test(`the organizer button glides to the hand's new centre after a spell's draw at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await load(page, 7, 0, {}, 4, spellState(7, 4));
    const cards = page.locator("[data-hand-card]");
    await expect(cards).toHaveCount(7);
    // Outlasts the row's own glide after a game loads.
    await page.waitForTimeout(1500);
    await cards.first().dblclick({ position: { x: 20, y: 30 } });
    await expect(cards).toHaveCount(6);
    await page.waitForTimeout(1200);
    const left = () => page.locator("[data-hand-organizer]").evaluate((button) => button.getBoundingClientRect().left);
    const before = await left();
    // What the browser is asked to animate, so that a slow machine's missed frames do not matter.
    await page.evaluate(() => {
      const glides: number[] = [];
      Object.assign(window, { buttonGlides: glides });
      const animate = Element.prototype.animate;
      Element.prototype.animate = function (this: Element, keyframes, options) {
        if (this.hasAttribute("data-hand-organizer")) glides.push(Number.parseFloat(String((keyframes as Keyframe[])[0].translate)));
        return animate.call(this, keyframes, options);
      };
    });
    await page.getByRole("button", { name: "Resolve", exact: true }).click();
    await page.mouse.move(10, 10);
    await expect(cards).toHaveCount(7);
    await page.waitForTimeout(1200);
    const after = await left();
    const glides = await page.evaluate(() => (window as unknown as { buttonGlides: number[] }).buttonGlides);
    expect(glides, "the button was given one glide").toHaveLength(1);
    // It starts behind where the button ends, on the side it came from, and covers part of the way.
    expect(glides[0] * (before - after)).toBeGreaterThan(0);
    expect(Math.abs(glides[0])).toBeGreaterThan(10);
    expect(Math.abs(glides[0])).toBeLessThan(Math.abs(after - before));
  });
}

// The hand's row glides sideways to a new centre (`--band-centre-shift`), as it does right after a game loads. A draw
// must aim at where the hand is going. The glide is made long here, so the draw always meets it.
for (const [width, height] of [[3840, 2160], [1920, 1080]] as const) {
  test(`a draw aims at where a gliding hand comes to rest at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await load(page, 7, 0);
    await expect(page.locator("[data-hand-card]")).toHaveCount(7);
    const centre = () => page.evaluate(() => document.documentElement.style.getPropertyValue("--band-centre-shift"));
    let target = "";
    let afterCommit = { target: "", gliding: 0 };
    const { flight, slot } = await drawForTurn(page, "[data-hand-card]", 7, async () => {
      await expect(page.locator("[data-hand-card]")).toHaveCount(8);
      afterCommit = {
        target: await centre(),
        gliding: await page.locator('[data-flex-zone="playerHandRow"]').evaluate((row) => row.getAnimations().length),
      };
    }, async () => {
      target = await centre();
      const toGo = await page.locator('[data-flex-zone="playerHandRow"]').evaluate((row) => {
        row.style.transition = "none";
        row.style.left = "0px";
        const start = row.getBoundingClientRect().left;
        row.style.left = "";
        const end = row.getBoundingClientRect().left;
        row.style.left = "0px";
        row.getBoundingClientRect();
        row.style.transition = "left 3s linear";
        row.style.left = "";
        row.getBoundingClientRect();
        return Math.abs(end - start);
      });
      expect(toGo, "the hand has a way to go").toBeGreaterThan(40);
    });
    expect(flight.gliding, "the hand was still gliding when the draw took aim").toBe(true);
    expect(afterCommit.target, "the draw leaves the hand's centre where it was").toBe(target);
    expect(afterCommit.gliding, "the draw leaves the running glide to finish").toBeGreaterThan(0);
    expectSameSlot(flight.aimed, slot);
  });
}

// The hand raises when its empty space is clicked and lowers when the pointer leaves it. A draw predicts its slot
// from the hand as it stands, so it must land in the raised slot too, and still end in its slot if the hand lowers.
for (const [width, height, hand] of [[1920, 1080, 7], [1366, 768, 7]] as const) {
  test(`a draw flies to its own slot in a raised ${hand}-card hand at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await load(page, hand, 0);
    await expect(page.locator("[data-hand-card]")).toHaveCount(hand);
    const area = (await page.locator("[data-player-hand]").boundingBox())!;
    // The empty space at the left of the hand: its own padding, left of the first (tilted) card.
    await page.mouse.click(area.x + 4, area.y + area.height * 0.6);
    await expect(page.locator("[data-player-hand][data-hand-raised]")).toHaveCount(1);
    const { flight, slot } = await drawForTurn(page, "[data-hand-card]", hand);
    await expect(page.locator("[data-player-hand][data-hand-raised]")).toHaveCount(1);
    expectSameSlot(flight.aimed, slot);
    expectSameSlot(flight.parked, slot);
  });
}

// The flight follows the hand's live pose: raising or lowering the hand while the card is in the air must not leave it
// parked at the pose it launched with.
for (const [width, height] of [[1920, 1080], [1366, 768]] as const) {
  for (const change of ["raised", "lowered"] as const) {
    test(`a draw still lands in its slot when the hand is ${change} during the flight at ${width}x${height}`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      await load(page, 7, 0);
      await expect(page.locator("[data-hand-card]")).toHaveCount(7);
      const area = (await page.locator("[data-player-hand]").boundingBox())!;
      const raise = () => page.mouse.click(area.x + 4, area.y + area.height * 0.6);
      if (change === "lowered") {
        await raise();
        await expect(page.locator("[data-player-hand][data-hand-raised]")).toHaveCount(1);
      }
      let toggledAt = 0;
      const { flight, slot } = await drawForTurn(page, "[data-hand-card]", 7, async () => {
        // Toggle only after a flight has painted while the hand still shows the old count (uncommitted).
        await expect.poll(() => page.evaluate(() => {
          const node = document.querySelector<HTMLElement>("[data-hand-draw-flight]");
          const state = window as unknown as { drawFlight?: { trail?: unknown[] } };
          return node !== null
            && getComputedStyle(node).visibility === "visible"
            && document.querySelectorAll("[data-hand-card]").length === 7
            && (state.drawFlight?.trail?.length ?? 0) >= 2;
        }), { intervals: [16] }).toBe(true);
        toggledAt = await page.evaluate(() => performance.now());
        if (change === "raised") await raise();
        else await page.mouse.move(10, 10);
      });
      await expect(page.locator("[data-player-hand][data-hand-raised]")).toHaveCount(change === "raised" ? 1 : 0);
      expectSameSlot(flight.parked, slot);
      const trail = await page.evaluate(() => {
        const state = window as unknown as { drawFlight: { trail: TrailPoint[] } };
        return state.drawFlight.trail;
      });
      const { before, after } = flightSteps(trail, toggledAt);
      expect(before.length, "the flight painted before the hand changed").toBeGreaterThan(0);
      expect(after.length, "the flight kept painting after the hand changed").toBeGreaterThan(0);
      expect(Math.max(...after), "the hand change bends the flight without a jump")
        .toBeLessThanOrEqual(2 * Math.max(...before) + 10);
    });
  }
}

test("an opponent's draw flies to its own slot with the log docked left", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await load(page, 4, 1, { logPanelLastChoice: "open", logDockSide: "left" });
  const { flight, slot } = await opponentDrawForTurn(page, "[data-opponent-hand-card]", 4);
  expectSameSlot(flight.parked, slot);
});

test("an opponent's draw flies to its own slot in a four-player split view", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await load(page, 4, 1, { multiplayerBoardLayout: "split" }, 4);
  const { flight, slot } = await opponentDrawForTurn(page, '[data-opponent-hand="1"] [data-opponent-hand-card]', 4);
  expectSameSlot(flight.parked, slot);
});

for (const [width, height] of [[1920, 1080], [1366, 1024]] as const) {
  test(`an opponent's draw flies to its own slot at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await load(page, 5, 1);
    const { flight, slot } = await opponentDrawForTurn(page, "[data-opponent-hand-card]", 5);
    expectSameSlot(flight.parked, slot);
  });
}

test("an opponent's draw flies nothing under reduced motion", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.setViewportSize({ width: 1920, height: 1080 });
  await load(page, 4, 1);
  await expect(page.getByRole("button", { name: /^(Pass Priority|Go to )/ })).toBeEnabled();
  await page.evaluate(() => {
    const seen = { flight: false };
    Object.assign(window, { opponentDraw: seen });
    const sample = () => {
      if (document.querySelector("[data-hand-draw-flight]")) seen.flight = true;
      requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
  });
  await page.keyboard.press("Space");
  await expect(page.locator("[data-opponent-hand-card]")).toHaveCount(5);
  await page.waitForTimeout(300);
  const seen = await page.evaluate(() => (window as Window & { opponentDraw?: { flight: boolean } }).opponentDraw?.flight);
  expect(seen, "reduced motion shows no flight").toBe(false);
});
