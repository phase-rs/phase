// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { waitForPassReady } from "./passReady";
import { watchLayoutSettle, type LayoutSettle } from "./layoutSettle";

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

interface Box { left: number; top: number; width: number; height: number }
interface Flight {
  /** The last place the flight painted before it handed over to the hand card. */
  parked: Box;
  /** The slot the flight was last aiming at before the hand committed the card. */
  aimed: Box;
  /** Whether the hand's row was still gliding sideways when that slot was first predicted. */
  gliding: boolean;
}

function drawState(handSize: number, active: number, seats: number, inGraveyard = 0, phase = "Upkeep") {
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
    graveyard: Array.from({ length: inGraveyard }, () => add(id, "Graveyard")),
  }));
  return {
    ...native, rng_seed: 1, turn_number: 3 + active, active_player: active, phase,
    players, seat_order: players.map(({ id }) => id), objects, battlefield: [], stack: [], exile: [], command_zone: [],
    ...(seats > 2 && {
      format_config: {
        ...(native.format_config as object), format: "FreeForAll", min_players: 2, max_players: seats, team_based: false,
      },
    }),
    next_object_id: next, priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

/** Records every flight from inside the page's own frames. */
async function recordFlights(page: Page, handCard: string, count: number) {
  await page.evaluate(({ handCard, count }) => {
    const seen: { parked?: unknown } = {};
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
        seen.parked = { parked: { left, top, width, height }, aimed, gliding };
      }
      requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
  }, { handCard, count });
}

interface PathPoint extends Box { aimTop: number; cards: number; raised: boolean }
interface FrameClock { frames: number; now: () => number; paints: PathPoint[] }

/** Advance one frame and return the sample taken at its paint, before sending any input. */
async function stepFrames(page: Page, phase: number) {
  await page.clock.pauseAt(await page.evaluate(() => Date.now() + 10_000));
  // Playwright schedules frames from monotonic ticks (performance.now), independent of Date.now.
  const pausedAt = await page.evaluate(() => performance.now());
  const toPhase = (phase - pausedAt % 16 + 16) % 16;
  if (toPhase) await page.clock.runFor(toPhase);
  expect(await page.evaluate(() => performance.now() % 16), "paused clock phase in ms").toBe(phase);

  await page.evaluate(() => {
    const now = performance.now.bind(performance);
    const clock: FrameClock = { frames: 0, now, paints: [] };
    Object.assign(window, { drawFrameClock: clock });
    const countFrame = () => {
      clock.frames++;
      requestAnimationFrame(countFrame);
    };
    requestAnimationFrame(countFrame);
    // The flight writes its aim and position in the same rAF callback. Observe that write
    // before a later timer can commit the hand, even if the step ends between frames.
    new MutationObserver((records) => {
      for (const { target: flight } of records) {
        if (!(flight instanceof HTMLElement) || !flight.isConnected || !flight.matches("[data-hand-draw-flight]")) continue;
        // The initial aim is written before the flight is visible.
        if (getComputedStyle(flight).visibility !== "visible") continue;
        const { left, top, width, height } = flight.getBoundingClientRect();
        clock.paints.push({
          left, top, width, height, aimTop: Number(flight.getAttribute("data-draw-aim")?.split(",")[1]),
          cards: document.querySelectorAll("[data-hand-card]").length,
          raised: document.querySelector("[data-player-hand][data-hand-raised]") !== null,
        });
      }
    }).observe(document.body, { subtree: true, attributes: true, attributeFilter: ["data-draw-aim"] });
    // A real clock moves on within a frame; on a frozen one Motion can leave a card's transform cleared.
    let seen = -1;
    let calls = 0;
    performance.now = () => {
      const time = now();
      if (time !== seen) { seen = time; calls = 0; }
      return time + Math.min(++calls * 0.001, 8);
    };
  });
  let frames = 0;
  return async () => {
    await page.clock.runFor(16);
    const sample = await page.evaluate(() => {
      const clock = (window as unknown as { drawFrameClock: FrameClock }).drawFrameClock;
      const [point, ...extra] = clock.paints.splice(0);
      const flying = document.querySelector("[data-hand-draw-flight]") !== null;
      return { frames: clock.frames, phase: clock.now() % 16, flying, point, extraPaints: extra.length };
    });
    expect(sample.frames - frames, "animation frames in one clock step").toBe(1);
    expect(sample.phase, "clock phase after one frame").toBe(phase);
    expect(sample.extraPaints, "extra flight paints in one clock step").toBe(0);
    frames = sample.frames;
    return sample;
  };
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
  page: Page, handSize: number, active: number, preferences: Record<string, unknown> = {}, seats = 2, inGraveyard = 0,
  phase = "Upkeep",
  state: object = drawState(handSize, active, seats, inGraveyard, phase),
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

const turnPassButton = (page: Page) => page.getByRole("button", { name: /^(Pass Priority|Go to )/ });

/** Pass priority until the active seat has drawn for the turn, and return its flight and settled card. */
async function drawForTurn(
  page: Page, handCard: string, count: number, during?: () => Promise<void>, before?: () => Promise<void>,
) {
  const pass = turnPassButton(page);
  // An empty hand already matches on the menu: wait for the player's priority.
  await expect(pass).toBeEnabled();
  await expect(page.locator(handCard)).toHaveCount(count);
  await recordFlights(page, handCard, count);
  // Wait before any test starts a glide that the draw must meet.
  await waitForPassReady([pass]);
  await before?.();
  const centre = await watchLayoutSettle(page, 600);
  await page.keyboard.press("Space");
  // Something checked while the card is in the air.
  await during?.();
  const slot = await settledDrawSlot(page, handCard, count, centre);
  const flight = await page.evaluate(() =>
    (window as unknown as { drawFlight: { parked?: Flight } }).drawFlight.parked);
  expect(flight, "the draw flew").toBeDefined();
  return { flight: flight!, slot };
}

/** The drawn card's box once it has landed and everything around it has stopped. */
async function settledDrawSlot(
  page: Page, handCard: string, count: number, centre: LayoutSettle,
) {
  await expect(page.locator(handCard)).toHaveCount(count + 1);
  await expect(page.locator("[data-hand-draw-flight]")).toHaveCount(0);
  const card = page.locator(`${handCard} >> nth=${count}`);
  const face = card.locator("xpath=descendant-or-self::*[@data-draw-hand-card]").first();
  await expect(card).toBeVisible();
  // A stationary pair can precede useBandCentring's 600 ms second measure.
  // Restart the observation on any glide, box change or new centring target.
  let previous = "";
  let since = 0;
  let slot!: Box;
  await expect.poll(async () => {
    const sample = await centre.sample(() => face.evaluate((node) => {
      const { left, top, width, height } = node.getBoundingClientRect();
      return {
        box: { left, top, width, height },
        shift: document.documentElement.style.getPropertyValue("--band-centre-shift"),
        gliding: document.querySelector('[data-flex-zone="playerHandRow"]')?.getAnimations().length ?? 0,
      };
    }));
    if (!sample) {
      previous = "";
      return 0;
    }
    const key = JSON.stringify(sample);
    if (key !== previous || sample.gliding) since = Date.now();
    previous = key;
    slot = sample.box;
    return Date.now() - since;
  }, { intervals: [100] }).toBeGreaterThan(600);
  await centre.stop();
  return slot;
}

function expectSameSlot(parked: Box, slot: Box, tolerance = 1.5) {
  for (const side of ["left", "top", "width", "height"] as const) {
    expect(Math.abs(parked[side] - slot[side]), `${side}: flew to ${parked[side]}, the card rests at ${slot[side]}`)
      .toBeLessThanOrEqual(tolerance);
  }
}

/** Pass priority until the active opponent has drawn for the turn: a face-down card flies to the slot their hand gives it. */
async function opponentDrawForTurn(page: Page, handCard: string, count: number) {
  await expect(page.locator(handCard)).toHaveCount(count);
  await recordFlights(page, handCard, count);
  await waitForPassReady([turnPassButton(page)]);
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
    await load(page, 7, 0, {}, 4, 0, undefined, spellState(7, 4));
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
    const resolve = page.getByRole("button", { name: "Resolve", exact: true });
    await waitForPassReady([resolve]);
    await resolve.click();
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
    await load(page, 7, 0, {}, 4, 0, undefined, spellState(7, 4));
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
    const resolve = page.getByRole("button", { name: "Resolve", exact: true });
    await waitForPassReady([resolve]);
    await resolve.click();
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

// The flight follows the hand's live pose: raising or lowering the hand while the card is in the air must bend the
// flight toward the new pose, over a few frames, and still land in the slot.
for (const [width, height, phase] of [[1920, 1080, 0], [1920, 1080, 8], [1366, 768, 0], [1366, 768, 8]] as const) {
  for (const change of ["raised", "lowered"] as const) {
    test(`a draw still lands in its slot when the hand is ${change} during the flight at ${width}x${height} (clock phase ${phase} ms)`, async ({ page }) => {
      await page.clock.install();
      await page.setViewportSize({ width, height });
      const fly = async (toggle: boolean) => {
        await load(page, 7, 0);
        await expect(page.locator("[data-hand-card]")).toHaveCount(7);
        const area = (await page.locator("[data-player-hand]").boundingBox())!;
        const raise = () => page.mouse.click(area.x + 4, area.y + area.height * 0.6);
        const raisedHand = page.locator("[data-player-hand][data-hand-raised]");
        if (change === "lowered") {
          await raise();
          await expect(raisedHand).toHaveCount(1);
        }
        await waitForPassReady([turnPassButton(page)]);
        const frame = await stepFrames(page, phase);
        const centre = await watchLayoutSettle(page, 600);
        const path: PathPoint[] = [];
        const advance = async () => {
          const { point, flying } = await frame();
          if (point) path.push(point);
          return flying;
        };
        await page.keyboard.press("Space");
        // The engine can take real time to reply while the browser clock is paused.
        const launchDeadline = Date.now() + 15_000;
        while (path.length < 2 && Date.now() < launchDeadline) await advance();
        const inputAt = path.length;
        expect(inputAt, "frames the flight painted before the input").toBe(2);
        for (const point of path) {
          expect(point.cards, "launch precedes the hand commit").toBe(7);
          expect(point.raised, "launch starts in the requested pose").toBe(change === "lowered");
        }
        if (toggle) {
          expect(await page.evaluate(() => {
            const flight = document.querySelector("[data-hand-draw-flight]");
            return flight !== null && getComputedStyle(flight).visibility === "visible"
              && document.querySelectorAll("[data-hand-card]").length === 7;
          }), "the flight is visible and uncommitted at input").toBe(true);
          if (change === "raised") await raise();
          else await page.mouse.move(10, 10);
        }
        const landingDeadline = Date.now() + 30_000;
        let flying = true;
        while (flying && Date.now() < landingDeadline) flying = await advance();
        expect(flying, "the flight still painted when the fixed steps ran out").toBe(false);
        expect(path.at(-1)?.cards, "the flight painted the committed hand").toBe(8);
        await page.clock.resume();
        const slot = await settledDrawSlot(page, "[data-hand-card]", 7, centre);
        await expect(raisedHand).toHaveCount((change === "lowered") !== toggle ? 1 : 0);
        return { slot, path, inputAt };
      };
      const { path: control } = await fly(false);
      const { slot, path, inputAt } = await fly(true);
      const toggled = path.findIndex((point) => point.raised === (change === "raised"));
      expect(toggled, "the hand changed while the flight was in the air").toBeGreaterThan(1);

      // Before the hand commits the card, the aim already bends to the new pose.
      const bend = path.slice(toggled + 6).filter((point) => point.cards === 7)
        .map((point) => (path[toggled - 1].aimTop - point.aimTop) * (change === "raised" ? 1 : -1));
      expect(bend.length, "the flight was still uncommitted some frames after the hand changed").toBeGreaterThan(0);
      expect(Math.max(...bend), "px by which the aim has moved toward the new pose").toBeGreaterThan(25);

      // A 16 ms frame moves the aim by at most about 9 px of the 50 px raise (90 ms follower).
      // Allow 20 px for sampling slack while catching a full 50 px snap hidden by the flight easing.
      const aimSteps = path.slice(inputAt).flatMap((point, i) => {
        const previous = path[inputAt + i - 1];
        if (previous.cards !== 7 || point.cards !== 7) return [];
        return [Math.abs(point.aimTop - previous.aimTop)];
      });
      expect(aimSteps.length, "pre-commit aim steps after the input").toBeGreaterThan(0);
      expect(Math.max(...aimSteps), "largest pre-commit aim step in px").toBeLessThanOrEqual(20);

      // On frames of one length a painted point stays on the curve: no sudden change of the step, no step back.
      const steps = path.slice(1).map((point, i) => ({ x: point.left - path[i].left, y: point.top - path[i].top }));
      const kinks = steps.slice(1).map((step, i) => Math.hypot(step.x - steps[i].x, step.y - steps[i].y));
      const toward = Math.sign(path[path.length - 1].left - path[0].left);
      const back = Math.max(...steps.map((step) => -toward * step.x));
      const before = steps.slice(0, inputAt - 1);
      const after = steps.slice(inputAt - 1);
      expect(after.length, "the flight kept painting after the input").toBeGreaterThan(0);
      expect(Math.max(...after.map((step) => Math.hypot(step.x, step.y))), "the hand change bends the flight without a jump")
        .toBeLessThanOrEqual(2 * Math.max(...before.map((step) => Math.hypot(step.x, step.y))) + 10);

      // Match the untoggled flight by horizontal position within the first ten frames after input.
      const uncommitted = control.filter((point) => point.cards === 7);
      const paintedTurn = path.slice(toggled, inputAt + 10).filter((point) => point.cards === 7).flatMap((point) => {
        const next = uncommitted.findIndex((sample) => toward * (sample.left - point.left) >= 0);
        if (next < 1) return [];
        const [start, end] = [uncommitted[next - 1], uncommitted[next]];
        const part = (point.left - start.left) / (end.left - start.left);
        const controlTop = start.top + part * (end.top - start.top);
        return [(point.top - controlTop) * (change === "raised" ? -1 : 1)];
      });
      expect(paintedTurn.length, "overlapping pre-commit samples from both flights").toBeGreaterThan(0);
      const turned = Math.max(...paintedTurn);
      expect(turned, "px by which the painted flight diverged toward the new pose").toBeGreaterThan(3);
      expectSameSlot(path[path.length - 1], slot);

      console.log(`draw path: ${path.length} points, largest change of step ${Math.max(...kinks).toFixed(1)} px, `
        + `largest step back ${back.toFixed(1)} px, aim bent ${Math.max(...bend).toFixed(1)} px, `
        + `painted turn ${turned.toFixed(1)} px`);
      expect(Math.max(...kinks), "px by which one step differs from the one before").toBeLessThanOrEqual(14);
      expect(back, "px of a step back").toBeLessThanOrEqual(1);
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
  await page.evaluate(() => {
    const seen = { flight: false };
    Object.assign(window, { opponentDraw: seen });
    const sample = () => {
      if (document.querySelector("[data-hand-draw-flight]")) seen.flight = true;
      requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
  });
  await waitForPassReady([turnPassButton(page)]);
  await page.keyboard.press("Space");
  await expect(page.locator("[data-opponent-hand-card]")).toHaveCount(5);
  await page.waitForTimeout(300);
  const seen = await page.evaluate(() => (window as Window & { opponentDraw?: { flight: boolean } }).opponentDraw?.flight);
  expect(seen, "reduced motion shows no flight").toBe(false);
});

// The board column clips what reaches past it and must never scroll: once something has scrolled it, a player has no
// way to scroll it back.
/** The column and everything above it that is scrolled, as "tag left,top". */
function scrolledBoxes(page: Page) {
  return page.locator("[data-game-board-column]").evaluate((board) => {
    const found: string[] = [];
    for (let element: Element | null = board; element; element = element.parentElement) {
      if (element.scrollLeft || element.scrollTop) found.push(`${element.tagName} ${element.scrollLeft},${element.scrollTop}`);
    }
    return found;
  });
}

for (const [width, height] of [[1920, 1080], [1366, 768]] as const) {
  for (const log of ["closed", "open"] as const) test(`the board never scrolls at ${width}x${height} with the log ${log}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await load(page, 7, 0, { logPanelLastChoice: log }, 3);
    await expect(page.locator("[data-hand-card]")).toHaveCount(7);
    const offenders: string[] = [];
    const check = async (after: string) => {
      const found = await scrolledBoxes(page);
      if (found.length) offenders.push(`${after}: ${found.join("; ")}`);
    };
    const focusable = "button, [tabindex], a[href], input, select, [role=button]";
    // By script, as a component that returns focus does.
    offenders.push(...await page.evaluate((selector) => {
      const column = document.querySelector<HTMLElement>("[data-game-board-column]")!;
      const found: string[] = [];
      for (const element of Array.from(document.querySelectorAll<HTMLElement>(selector))) {
        element.focus();
        for (let box: HTMLElement | null = column; box; box = box.parentElement) {
          if (box.scrollLeft || box.scrollTop) found.push(`focus() ${element.getAttribute("data-testid") ?? element.textContent?.slice(0, 30)}: ${box.scrollLeft},${box.scrollTop}`);
          box.scrollLeft = 0;
          box.scrollTop = 0;
        }
      }
      return found;
    }, focusable));
    // By keyboard, noting where the priority buttons' focus rings are drawn: all of each has to be on screen.
    // Every visit is kept: a later, whole ring must not hide an earlier one that was cut off or could not be seen.
    const rings: Record<string, { style: string; wide: boolean; colored: boolean; button: string; inside: boolean }[]> = {};
    for (let press = 0; press < 60; press++) {
      await page.keyboard.press("Tab");
      await check(`Tab ${press + 1}`);
      const ring = await page.evaluate(async () => {
        const chip = document.activeElement;
        const id = chip?.getAttribute("data-testid");
        if (id !== "bar-mode-chip" && id !== "bar-manual") return null;
        const face = chip!.querySelector("span[aria-hidden]")!;
        // The ring fades in: it is read where it comes to rest.
        await Promise.all(face.getAnimations().map((animation) => animation.finished));
        const style = getComputedStyle(face);
        const box = face.getBoundingClientRect();
        const paint = document.createElement("canvas").getContext("2d")!;
        paint.fillStyle = style.outlineColor;
        paint.fillRect(0, 0, 1, 1);
        // The row is zoomed, so the ring's reach is too.
        const reach = (parseFloat(style.outlineWidth) + parseFloat(style.outlineOffset)) * (box.height / (face as HTMLElement).offsetHeight);
        const column = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
        // The bar's row clips sideways.
        const bar = chip!.closest("[data-hud-bar-content]")!;
        const row = bar.getBoundingClientRect();
        const inside = (clip: DOMRect, sideways: boolean, upright: boolean) =>
          (!sideways || (box.left - reach >= clip.left && box.right + reach <= clip.right))
          && (!upright || (box.top - reach >= clip.top && box.bottom + reach <= clip.bottom));
        return {
          id, style: style.outlineStyle, wide: parseFloat(style.outlineWidth) > 0, colored: paint.getImageData(0, 0, 1, 1).data[3] > 0,
          button: getComputedStyle(chip!).outlineStyle,
          inside: inside(column, true, true) && inside(row, true, getComputedStyle(bar).overflowY !== "visible"),
        };
      });
      if (!ring) continue;
      const { id, ...drawn } = ring;
      (rings[id] ??= []).push(drawn);
      await page.screenshot({ path: test.info().outputPath(id === "bar-mode-chip" ? "mode-ring.png" : "manual-ring.png") });
    }
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    // Before any prompt covers it: is the button's icon all on screen, and does it take the pointer?
    const iconUsable = await page.getByTestId("bar-mode-chip").evaluate((chip) => {
      const box = chip.querySelector("span[aria-hidden]")!.getBoundingClientRect();
      const column = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
      const takes = (y: number) => chip.contains(document.elementFromPoint(box.left + box.width / 2, y));
      return box.bottom <= column.bottom && takes(box.top + 2) && takes(box.bottom - 2);
    });
    await drawForTurn(page, "[data-hand-card]", 7);
    await check("the drawn card");
    // Passing on to cleanup with eight cards asks for a discard.
    const prompt = page.getByRole("dialog", { name: /^Discard/ });
    const advance = turnPassButton(page);
    for (let pass = 0; pass < 20; pass++) {
      await waitForPassReady([advance], prompt);
      if (await prompt.isVisible()) break;
      await page.keyboard.press("Space");
      await page.waitForTimeout(500);
    }
    // Soft, so that a turn that does not get there still reports what scrolled.
    await expect.soft(prompt).toBeVisible();
    await check("the discard prompt");
    // Whatever else brings something into view, looked at after each call: a later one could scroll back.
    offenders.push(...await page.locator("[data-game-board-column]").evaluate((board) => {
      const found: string[] = [];
      for (const element of Array.from(board.querySelectorAll("*"))) {
        element.scrollIntoView({ block: "nearest", inline: "nearest" });
        for (let box: Element | null = board; box; box = box.parentElement) {
          if (box.scrollLeft || box.scrollTop) found.push(`scrollIntoView ${element.tagName}: ${box.scrollLeft},${box.scrollTop}`);
          box.scrollLeft = 0;
          box.scrollTop = 0;
        }
      }
      return found;
    }));
    await page.locator("[data-game-board-column]").evaluate((board) => {
      for (let element: Element | null = board; element; element = element.parentElement) element.scrollTo(9999, 9999);
    });
    await check("scrollTo");
    expect(offenders.slice(0, 12)).toEqual([]);
    await expect(page.locator("[data-game-board-column]")).toHaveCSS("overflow", "clip");
    // Clipping must not cost the controls whose focus used to move the board: their icons' focus rings are on screen,
    // and the mode button's icon takes the pointer. Only unseen margin reaches below the screen.
    const drawn = { style: "solid", wide: true, colored: true, button: "none", inside: true };
    expect(Object.keys(rings).sort()).toEqual(["bar-manual", "bar-mode-chip"]);
    for (const visits of Object.values(rings)) expect(visits).toEqual(visits.map(() => drawn));
    expect(iconUsable).toBe(true);
  });
}

/** Tabs to "End turn" and reports whether all of it is inside the board column and takes the pointer. */
async function tabToEndTurn(page: Page) {
  const endTurn = page.getByRole("button", { name: /^End turn/ });
  await expect(endTurn).toBeEnabled();
  for (let press = 0; press < 80 && !(await endTurn.evaluate((element) => element === document.activeElement)); press++) {
    await page.keyboard.press("Tab");
  }
  await expect(endTurn).toBeFocused();
  return endTurn.evaluate((button) => {
    const box = button.getBoundingClientRect();
    const column = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
    return {
      inside: box.left >= column.left - 0.5 && box.right <= column.right + 0.5 && box.top >= column.top - 0.5 && box.bottom <= column.bottom + 0.5,
      takesPointer: button.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2)),
    };
  });
}

/** How far the widget in `zone` is drawn from its dock. */
function offsetOf(page: Page, zone: string) {
  return page.locator(`[data-flex-zone='${zone}']`).evaluate((widget) => {
    const { transform } = getComputedStyle(widget);
    const matrix = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
    return { dx: Math.round(matrix.e), dy: Math.round(matrix.f) };
  });
}

/** The widget's controls drawn outside the board column, by name. */
function controlsOutside(page: Page, zone: string) {
  return page.locator(`[data-flex-zone='${zone}']`).evaluate((widget) => {
    const column = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
    return Array.from(widget.querySelectorAll<HTMLElement>("button, a[href], input, select, [tabindex]:not([tabindex='-1']), [data-hud-plate]"))
      .filter((control) => {
        const box = control.getBoundingClientRect();
        if (!box.width || !box.height || getComputedStyle(control).visibility === "hidden") return false;
        return box.left < column.left - 0.5 || box.right > column.right + 0.5
          || box.top < column.top - 0.5 || box.bottom > column.bottom + 0.5;
      })
      .map((control) => control.getAttribute("aria-label") ?? control.textContent?.trim().slice(0, 30) ?? control.tagName);
  });
}

/** How far the widget's rightmost control stands from the board column's right edge. */
function rightGap(page: Page, zone: string) {
  return page.locator(`[data-flex-zone='${zone}']`).evaluate((widget) => {
    const column = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
    const controls = widget.querySelectorAll<HTMLElement>("button, a[href], input, select, [tabindex]:not([tabindex='-1']), [data-hud-plate]");
    return column.right - Math.max(...Array.from(controls, (control) => control.getBoundingClientRect())
      .filter((box) => box.width && box.height).map((box) => box.right));
  });
}

/** The zoom an element is drawn at: the product of CSS `zoom` over it and its ancestors. */
function drawnZoom(page: Page, selector: string) {
  return page.locator(selector).evaluate((node) => {
    let zoom = 1;
    for (let at: Element | null = node; at; at = at.parentElement) zoom *= Number(getComputedStyle(at).zoom) || 1;
    return zoom;
  });
}

/** The rail's phone controls by accessible name: each inside the board column, taking the pointer at its centre, and reached by Tab. */
async function expectRailControlsUsable(page: Page, covered?: string) {
  for (const [name, label] of [
    ["Priority mode", "Priority control: Full control"],
    ["Manual mana", "Manual"],
    ["End turn", /^End turn/],
  ] as const) {
    const control = typeof label === "string"
      ? page.getByRole("button", { name: label, exact: true })
      : page.getByRole("button", { name: label });
    await expect(control, `${name} is enabled`).toBeEnabled();
    for (let press = 0; press < 100 && !(await control.evaluate((element) => element === document.activeElement)); press++) {
      await page.keyboard.press("Tab");
    }
    await expect(control, `${name} is reached by Tab`).toBeFocused();
    expect(await control.evaluate((button) => {
      const box = button.getBoundingClientRect();
      const column = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
      return {
        inside: box.left >= column.left - 0.5 && box.right <= column.right + 0.5
          && box.top >= column.top - 0.5 && box.bottom <= column.bottom + 0.5,
        takesPointer: button.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2)),
      };
    }), `${name} is inside the board and takes the pointer`).toEqual({ inside: true, takesPointer: name !== covered });
  }
}

const seen = { inside: true, takesPointer: true };

test("a rail dragged to the bottom edge and saved keeps End turn on the board", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await load(page, 7, 0);
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Visual", exact: true }).click();
  await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
  await expect(settings).toHaveCount(0);

  // Grabbed near its top and let go at the bottom edge, which would leave only a strip of it on screen.
  const controls = (await page.locator("[data-mobile-action-right]").boundingBox())!;
  const start = { x: controls.x + controls.width / 2, y: controls.y + 8 };
  await page.mouse.move(start.x, start.y);
  await page.mouse.down();
  await page.mouse.move(start.x, (start.y + 1079) / 2, { steps: 6 });
  await page.mouse.move(start.x, 1079, { steps: 6 });
  await page.mouse.up();
  await page.getByRole("button", { name: "Done", exact: true }).click();
  // The drag happened, and what was saved is where the rail stands.
  const saved = await page.evaluate(() => JSON.parse(localStorage.getItem("phase-preferences")!).state.flexLayout.widgets.actionRail);
  expect(saved.dy).toBeGreaterThan(0);
  await expect.poll(() => offsetOf(page, "actionRail")).toEqual(saved);

  expect(await tabToEndTurn(page)).toEqual(seen);
  expect(await scrolledBoxes(page)).toEqual([]);
});

// A place saved on another screen: far below, far above, and one that fits, which must not be moved.
for (const [name, width, height, seats, touch] of [
  ["a split table", 1920, 1080, 3, false],
  ["a smaller window", 1366, 768, 2, false],
  ["a narrow window", 900, 700, 2, false],
  ["a phone held upright", 390, 844, 2, true],
  ["a phone held sideways", 844, 390, 2, true],
] as const) {
  test.describe(name, () => {
    test.use({ hasTouch: touch, isMobile: touch });
    for (const dy of [900, -2000]) test(`a rail saved ${dy} px from its dock keeps End turn on the board`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      await load(page, 7, 0, { flexLayout: { widgets: { actionRail: { dx: 0, dy } } } }, seats);
      expect(await tabToEndTurn(page)).toEqual(seen);
      expect(await scrolledBoxes(page)).toEqual([]);
    });
  });
}

test("a rail saved inside the board stays where it was saved", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await load(page, 7, 0, { flexLayout: { widgets: { actionRail: { dx: -300, dy: -200 } } } });
  await expect(page.getByRole("button", { name: /^End turn/ })).toBeEnabled();
  await expect.poll(() => offsetOf(page, "actionRail")).toEqual({ dx: -300, dy: -200 });
});

/** Each mobile action cluster's visible buttons, and any that are off the board or miss the pointer. */
function railButtonFaults(page: Page) {
  return page.evaluate(() => {
    const column = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
    return ["[data-mobile-action-left]", "[data-mobile-action-right]"].map((selector) => {
      const group = document.querySelector(selector);
      const visible = (group ? Array.from(group.querySelectorAll<HTMLElement>("button")) : []).filter((button) => {
        const box = button.getBoundingClientRect();
        return box.width > 0 && box.height > 0 && getComputedStyle(button).visibility !== "hidden";
      });
      const faults = visible.flatMap((button) => {
        const box = button.getBoundingClientRect();
        const name = (button.getAttribute("aria-label") ?? button.textContent ?? "").trim().replace(/\s+/g, " ").slice(0, 40);
        const inside = box.left >= column.left - 0.5 && box.right <= column.right + 0.5
          && box.top >= column.top - 0.5 && box.bottom <= column.bottom + 0.5;
        if (!inside) return [`${name}: off the board`];
        const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
        return hit && button.contains(hit) ? [] : [`${name}: misses the pointer`];
      });
      return { selector, count: visible.length, faults };
    });
  });
}

async function expectRailButtonsOnBoard(
  page: Page, needed = ["[data-mobile-action-left]", "[data-mobile-action-right]"], known: string[] = [],
) {
  // The board appears some time after the load; the check below reads it.
  await expect(page.getByRole("button", { name: /^End turn/ })).toBeEnabled();
  await expect.poll(async () => {
    const groups = await railButtonFaults(page);
    return {
      missing: groups.filter((group) => needed.includes(group.selector) && group.count === 0).map((group) => group.selector),
      faults: groups.flatMap((group) => group.faults.map((fault) => `${group.selector} ${fault}`)),
    };
  }).toEqual({ missing: [], faults: known });
}

test.describe("an enlarged rail on a phone", () => {
  test.use({ hasTouch: true, isMobile: true });
  const steps = [["default step", "Upkeep"], ["End Combat step", "EndCombat"]] as const;
  for (const [width, height] of [[390, 844], [320, 700]] as const) {
    for (const [step, phase] of steps) test(`scale 2 at ${width}x${height} in the ${step} keeps the rail on the board`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      await load(page, 7, 0, { flexLayout: { scales: { actionRail: 2 } } }, 2, 0, phase);
      // One known case, the same as at 1x on main: 320 px wide in End Combat, the action panel covers
      // Manual mana's centre. It is asserted as covered, so this fails once that is fixed.
      const covered = width === 320 && phase === "EndCombat";
      const usable = async () => {
        await expectRailButtonsOnBoard(page, undefined, covered ? ["[data-mobile-action-left] Manual: misses the pointer"] : []);
        await expectRailControlsUsable(page, covered ? "Manual mana" : undefined);
      };
      await usable();
      expect(await scrolledBoxes(page)).toEqual([]);

      await page.getByRole("button", { name: "Game menu", exact: true }).click();
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      const settings = page.getByRole("dialog", { name: "Settings", exact: true });
      await settings.getByRole("button", { name: "Visual", exact: true }).click();
      await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
      await expect(settings).toHaveCount(0);
      // The rail's own left padding is clear of both groups; +300px stays inside even 320px wide.
      const rail = (await page.locator("[data-flex-zone='actionRail']").boundingBox())!;
      const start = { x: rail.x + 8, y: rail.y + rail.height / 2 };
      await page.mouse.move(start.x, start.y);
      await page.mouse.down();
      await page.mouse.move(start.x + 150, start.y, { steps: 6 });
      await page.mouse.move(start.x + 300, start.y, { steps: 6 });
      // The drag followed the pointer; a release snaps home (dx 0) and clears the saved offset.
      await expect.poll(async () => (await offsetOf(page, "actionRail")).dx, { message: "the drag moved the rail" }).not.toBe(0);
      await page.mouse.up();
      await page.getByRole("button", { name: "Done", exact: true }).click();
      await expect(page.getByRole("button", { name: "Done", exact: true })).toHaveCount(0);

      await usable();
      expect(await scrolledBoxes(page)).toEqual([]);
      const saved = await page.evaluate(() =>
        JSON.parse(localStorage.getItem("phase-preferences")!).state.flexLayout.scales.actionRail);
      expect(saved).toBe(2);
    });
  }

  for (const [step, phase] of steps) test(`scale 2 at 568x320 sideways in the ${step} keeps the rail buttons on the board`, async ({ page }) => {
    await page.setViewportSize({ width: 568, height: 320 });
    await load(page, 7, 0, { flexLayout: { scales: { actionRail: 2 } } }, 2, 0, phase);
    await expectRailButtonsOnBoard(page, ["[data-mobile-action-right]"]);
    expect(await scrolledBoxes(page)).toEqual([]);
  });

  test("scale 2 at 390x844 keeps its enlarged rail when the phone turns to a wider portrait", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await load(page, 7, 0, { flexLayout: { scales: { actionRail: 2 } } }, 2);
    await expect(page.getByRole("button", { name: /^End turn/ })).toBeEnabled();
    await page.setViewportSize({ width: 768, height: 1024 });
    await expect.poll(() => page.locator("[data-flex-zone='actionRail']").evaluate((rail) => {
      const { transform } = getComputedStyle(rail);
      return new DOMMatrixReadOnly(transform === "none" ? undefined : transform).a;
    })).toBeGreaterThan(1.05);
    await expectRailButtonsOnBoard(page);
    expect(await scrolledBoxes(page)).toEqual([]);
    const saved = await page.evaluate(() =>
      JSON.parse(localStorage.getItem("phase-preferences")!).state.flexLayout.scales.actionRail);
    expect(saved).toBe(2);
  });
});

test("a player's piles dragged past the bottom-left corner saves where it stands", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await load(page, 7, 0, {}, 2, 1);
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Visual", exact: true }).click();
  await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
  await expect(settings).toHaveCount(0);

  const piles = page.locator("[data-flex-zone='playerPiles']");
  const button = (await piles.locator("button:enabled").first().boundingBox())!;
  const from = { x: button.x + button.width / 2, y: button.y + button.height / 2 };
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(from.x / 2, (from.y + 1079) / 2, { steps: 6 });
  await page.mouse.move(0, 1079, { steps: 6 });
  await page.mouse.up();
  await page.getByRole("button", { name: "Done", exact: true }).click();
  await expect(page.getByRole("button", { name: "Done", exact: true })).toHaveCount(0);

  await expect.poll(async () => {
    const stored = await page.evaluate(() =>
      JSON.parse(localStorage.getItem("phase-preferences")!).state.flexLayout.widgets.playerPiles as { dx: number; dy: number } | undefined);
    if (!stored) return false;
    const drawn = await offsetOf(page, "playerPiles");
    return stored.dx === drawn.dx && stored.dy === drawn.dy;
  }).toBe(true);
  await expect.poll(() => piles.locator("button").evaluateAll((buttons) => {
    const column = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
    return buttons.every((button) => {
      const box = button.getBoundingClientRect();
      if (!box.width || !box.height || getComputedStyle(button).visibility === "hidden") return true;
      return box.left >= column.left - 0.5 && box.right <= column.right + 0.5
        && box.top >= column.top - 0.5 && box.bottom <= column.bottom + 0.5;
    });
  })).toBe(true);
});

// The viewer's seat in a split layout is drawn below 1x when its cards do not fit. No board holds that zoom
// still, so these set the same CSS zoom on the same element themselves.
const SEAT = '[data-testid="player-area-0"] > div:has([data-flex-zone="playerHud"])';
const split = (dx: number) => ({
  multiplayerBoardLayout: "split", multiplayerSplitLayoutNudgeDismissed: true,
  flexLayout: { widgets: { playerHud: { dx, dy: 0 } } },
});

async function expectHudAtRightEdge(page: Page) {
  // At the edge, neither short of it nor past it: limits worked out in screen pixels, or left over from 1x, leave a gap.
  // The zoom is read in the same frame as the gap, so a zoom lost in between cannot pass.
  await expect.poll(async () => {
    const zoom = await drawnZoom(page, "[data-flex-zone='playerHud']");
    const gap = await rightGap(page, "playerHud");
    const outside = await controlsOutside(page, "playerHud");
    return { zoomed: zoom < 0.95, atEdge: Math.abs(gap) <= 2, outside };
  }).toEqual({ zoomed: true, atEdge: true, outside: [] });
}

async function zoomSeatFromTheStart(page: Page) {
  await page.addInitScript((selector) => {
    addEventListener("DOMContentLoaded", () => {
      const style = document.createElement("style");
      style.textContent = `${selector} { zoom: 0.6 !important; }`;
      document.head.append(style);
    });
  }, SEAT);
}

test("a HUD saved far off a seat drawn below 1x is restored at the board's edge", async ({ page }) => {
  await zoomSeatFromTheStart(page);
  await page.setViewportSize({ width: 768, height: 1024 });
  await load(page, 7, 0, split(2500), 4);
  await expect(page.locator("[data-flex-zone='playerHud'] [data-hud-plate]")).toBeVisible();
  await expectHudAtRightEdge(page);
});

test("a HUD dropped past the edge of a seat drawn below 1x saves where it then stands", async ({ page }) => {
  await zoomSeatFromTheStart(page);
  await page.setViewportSize({ width: 768, height: 1024 });
  await load(page, 7, 0, split(0), 4);
  const plate = page.locator("[data-flex-zone='playerHud'] [data-hud-plate]");
  await expect(plate).toBeVisible();
  await expect.poll(() => drawnZoom(page, "[data-flex-zone='playerHud']")).toBeLessThan(0.95);
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Visual", exact: true }).click();
  await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
  await expect(settings).toHaveCount(0);
  // A drag below 1x travels less than the pointer, so it takes several to pass the edge.
  for (let drag = 0; drag < 3; drag++) {
    const box = (await plate.boundingBox())!;
    const start = { x: box.x + 10, y: box.y + box.height / 2 };
    await page.mouse.move(start.x, start.y);
    await page.mouse.down();
    await page.mouse.move((start.x + 767) / 2, start.y, { steps: 6 });
    await page.mouse.move(767, start.y, { steps: 6 });
    await page.mouse.up();
  }
  await page.getByRole("button", { name: "Done", exact: true }).click();
  await expect(page.getByRole("button", { name: "Done", exact: true })).toHaveCount(0);
  await expectHudAtRightEdge(page);
  await expect.poll(async () => {
    const stored = await page.evaluate(() =>
      JSON.parse(localStorage.getItem("phase-preferences")!).state.flexLayout.widgets.playerHud as { dx: number; dy: number });
    const drawn = await offsetOf(page, "playerHud");
    return stored.dx === drawn.dx && stored.dy === drawn.dy;
  }).toBe(true);
});

test("a HUD at the edge is fitted again when its seat's zoom changes", async ({ page }) => {
  await page.setViewportSize({ width: 768, height: 1024 });
  await load(page, 7, 0, split(2500), 4);
  await expect(page.locator("[data-flex-zone='playerHud'] [data-hud-plate]")).toBeVisible();
  await expect.poll(() => rightGap(page, "playerHud")).toBeLessThanOrEqual(2);
  // Held by a stylesheet the seat's own fitting cannot override; the inline write is the one the app makes.
  await page.addStyleTag({ content: `${SEAT} { zoom: 0.6 !important; }` });
  await page.locator(SEAT).evaluate((seat) => { seat.style.zoom = "0.6"; });
  await expectHudAtRightEdge(page);
});

// The other widgets that can be moved and hold buttons. (The stack panel has limits of its own.)
const hudAt = (table: "oneVsOne" | "multiplayer", offset: object) => ({ opponentHudByTableSize: { [table]: offset } });
for (const widget of [
  { name: "the player's piles", zone: "playerPiles", width: 1920, seats: 2, at: (offset: object) => ({ widgets: { playerPiles: offset } }), off: { dx: -900, dy: -2000 }, within: { dx: 60, dy: -60 }, dockMoves: "[data-flex-zone='playerPiles']" },
  { name: "the opponent's piles", zone: "opponentPiles", width: 1920, seats: 2, at: (offset: object) => ({ widgets: { opponentPiles: offset } }), off: { dx: 900, dy: 2000 }, within: { dx: -60, dy: 60 } },
  { name: "the opponent's HUD", zone: "opponentHud", width: 1920, seats: 2, at: (offset: object) => hudAt("oneVsOne", offset), off: { dx: 2500, dy: 0 }, within: { dx: 60, dy: 40 }, plate: true },
  { name: "the opponents' tabs", zone: "opponentHud", width: 1920, seats: 3, at: (offset: object) => hudAt("multiplayer", offset), off: { dx: 2500, dy: 1500 }, within: { dx: 0, dy: 40 } },
  { name: "the stacked player HUD", zone: "playerHud", width: 900, seats: 2, at: (offset: object) => ({ widgets: { playerHud: offset } }), off: { dx: 2500, dy: 900 }, within: { dx: 0, dy: -40 }, plate: true },
]) {
  test.describe(widget.name, () => {
    const open = async (page: Page, preferences: Record<string, unknown>) => {
      await page.setViewportSize({ width: widget.width, height: widget.width === 900 ? 700 : 1080 });
      await load(page, 7, 0, { multiplayerBoardLayout: "focused", ...preferences }, widget.seats, 1);
      await expect(page.locator("[data-hand-card]")).toHaveCount(7);
    };

    // An idle plate is no button yet (it is one when its player can be targeted): it is checked itself.
    if (widget.plate) test("saved off the screen, has its plate on the board", async ({ page }) => {
      await open(page, { flexLayout: widget.at(widget.off) });
      const plate = page.locator(`[data-flex-zone='${widget.zone}'] [data-hud-plate]`);
      await expect.poll(() => plate.evaluate((element) => {
        const box = element.getBoundingClientRect();
        const column = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
        return box.left >= column.left - 1 && box.right <= column.right + 1 && box.top >= column.top - 1 && box.bottom <= column.bottom + 1;
      })).toBe(true);
    });
    else test("saved off the screen, has the button Tab reaches on the board", async ({ page }) => {
      await open(page, { flexLayout: widget.at(widget.off) });
      const inZone = () => page.evaluate((zone) => {
        const focused = document.activeElement;
        if (!focused?.closest(`[data-flex-zone='${zone}']`)) return null;
        const box = focused.getBoundingClientRect();
        const column = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
        return box.left >= column.left - 1 && box.right <= column.right + 1 && box.top >= column.top - 1 && box.bottom <= column.bottom + 1;
      }, widget.zone);
      let reached: boolean | null = null;
      for (let press = 0; press < 80 && reached === null; press++) {
        await page.keyboard.press("Tab");
        reached = await inZone();
      }
      expect(reached).toBe(true);
      expect(await scrolledBoxes(page)).toEqual([]);
      if (!widget.dockMoves) return;
      // A widget's dock can move during play with nothing resizing (a HUD's row): focus entering it fits it again.
      await page.evaluate(() => (document.activeElement as HTMLElement).blur());
      await page.addStyleTag({ content: `${widget.dockMoves} { translate: 0 -200px; }` });
      reached = null;
      for (let press = 0; press < 80 && reached === null; press++) {
        await page.keyboard.press("Tab");
        reached = await inZone() === null ? null : true;
      }
      await expect.poll(inZone).toBe(true);
    });

    test("saved on the board, stays exactly there", async ({ page }) => {
      await open(page, { flexLayout: widget.at(widget.within) });
      await expect.poll(() => offsetOf(page, widget.zone)).toEqual(widget.within);
    });

    test("never moved, stays docked", async ({ page }) => {
      await open(page, {});
      await expect.poll(() => offsetOf(page, widget.zone)).toEqual({ dx: 0, dy: 0 });
    });
  });
}

// The WebGL effects layer prepares itself while the board rests, so it is there before the first effect.
test("the effects layer is ready before anything has moved", async ({ page }) => {
  await load(page, 7, 0, { cardAnimationStyle: "webgl", vfxQuality: "full" });
  await expect(page.locator("[data-hand-card]")).toHaveCount(7);
  await expect(page.locator("canvas[data-card-vfx]")).toHaveAttribute("data-card-vfx-state", "ready", { timeout: 60_000 });
});
