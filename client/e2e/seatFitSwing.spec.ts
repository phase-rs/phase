// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// A combat swing must not shrink the viewer's seat. The swing (CardSlamAnimation) moves the real permanent with the independent
// `translate`, `scale` and `rotate` properties. The split view's seat fit (useFitSeatZoom) measures each card's place with the
// card's movement taken out (index.css, data-seat-fit-probe), but it took out only `transform`. A fit that ran during a swing
// saw the attacker outside its seat, zoomed the whole seat down, and nothing gave the size back when the swing ended: no
// permanent left and no pane changed. Each later combat could step it lower (the 3-seat game where the viewer's board drew at
// about 0.4 of the opponents').
//
// State: the shipped Load Game State UI and the real WASM adapter, at the app's default preferences (art-crop cards); the board is
// the one reported (2000x1273, two opponents in split view, the viewer with 6 lands, 4 creatures and a token pile).
function readContract(name: string): Record<string, unknown> {
  const value: unknown = JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8"));
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${name} is not an object`);
  return Object.fromEntries(Object.entries(value));
}
const nativeDefaults = (() => {
  const data = readContract("state_update.json").data;
  if (!data || typeof data !== "object" || !("state" in data) || !data.state || typeof data.state !== "object") {
    throw new Error("StateUpdate contract fixture has no state");
  }
  return Object.fromEntries(Object.entries(data.state));
})();
const nativeObjectDefaults = readContract("game_object.json");
const nativePlayerDefaults = (() => {
  const players = nativeDefaults.players;
  const first: unknown = Array.isArray(players) ? players[0] : undefined;
  if (!first || typeof first !== "object") throw new Error("StateUpdate contract fixture has no players");
  return Object.fromEntries(Object.entries(first));
})();

const noAbilities = { abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [] };
const database = {
  island: {
    name: "Island", mana_cost: { type: "NoCost" }, card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Island"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {U}.)", ...noAbilities,
  },
  "sol ring": {
    name: "Sol Ring", mana_cost: { type: "Cost", generic: 1, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "{T}: Add {C}{C}.", ...noAbilities,
  },
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: { type: "Cost", generic: 1, shards: ["Green"] }, card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: { type: "Fixed", value: 2 }, toughness: { type: "Fixed", value: 2 }, loyalty: null, defense: null, oracle_text: null, ...noAbilities,
  },
};

function boardObject(id: number, owner: number, kind: "land" | "artifact" | "creature", overrides: Record<string, unknown> = {}) {
  const card = kind === "land" ? database.island : kind === "artifact" ? database["sol ring"] : database["grizzly bears"];
  const stat = kind === "creature" ? 2 : null;
  return {
    ...nativeObjectDefaults, id, card_id: id, owner, controller: owner, zone: "Battlefield",
    name: card.name, base_name: card.name, card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost, power: stat, base_power: stat, toughness: stat, base_toughness: stat,
    loyalty: null, base_loyalty: null, color: [], base_color: [], keywords: [], base_keywords: [], abilities: [], base_abilities: [],
    trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
    replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1, entered_battlefield_turn: 0, ...overrides,
  };
}

type Seat = { lands: number; creatures: number; tokens: number; artifacts?: number; commander?: boolean };
/** The reported board. Ids are stable per seat and kind, so a later state changes exactly the permanents it differs in. Each land
 *  and creature carries its own counter so none pile up; the tokens are identical, so they form one pile. */
const REPORTED: Seat[] = [{ lands: 6, creatures: 4, tokens: 6 }, { lands: 7, creatures: 5, tokens: 7 }, { lands: 6, creatures: 3, tokens: 13 }];

/** Where the game stands: the viewer's turn 5 before combat unless said otherwise. `declaringAttackers` waits on the viewer to
 *  declare attackers, a decision the client never passes on its own, so the game stays at that step until the test moves it. */
type Moment = { creaturesTapped?: boolean; declaringAttackers?: boolean };

/** `creaturesTapped`: the viewer's creatures have attacked (CR 508.1f: declaring attackers taps them). */
function boardState(seats: Seat[], { creaturesTapped = false, declaringAttackers = false }: Moment = {}) {
  const objects: ReturnType<typeof boardObject>[] = [];
  const commanders: ReturnType<typeof boardObject>[] = [];
  seats.forEach(({ lands, creatures, tokens, artifacts = 0, commander = false }, seat) => {
    const tapped = seat === 0 && creaturesTapped;
    for (let i = 0; i < lands; i++) objects.push(boardObject(1000 + seat * 100 + i, seat, "land", { counters: { charge: i + 1 } }));
    for (let i = 0; i < creatures; i++) objects.push(boardObject(1050 + seat * 100 + i, seat, "creature", { counters: { P1P1: i + 1 }, tapped }));
    for (let i = 0; i < artifacts; i++) objects.push(boardObject(1080 + seat * 100 + i, seat, "artifact"));
    if (commander) commanders.push(boardObject(1090 + seat * 100, seat, "creature", { zone: "Command", is_commander: true }));
    for (let i = 0; i < tokens; i++) objects.push(boardObject(3000 + seat * 100 + i, seat, "creature", { is_token: true, tapped }));
  });
  const hand = Array.from({ length: 5 }, (_, i) => ({ ...boardObject(5000 + i, 0, i % 2 ? "creature" : "land"), zone: "Hand" }));
  const waitingFor = declaringAttackers
    ? { type: "DeclareAttackers", data: { player: 0, valid_attacker_ids: [], valid_attack_targets: [{ type: "Player", data: 1 }, { type: "Player", data: 2 }] } }
    : { type: "Priority", data: { player: 0 } };
  return {
    ...nativeDefaults, rng_seed: 1, turn_number: 5, active_player: 0, phase: declaringAttackers ? "DeclareAttackers" : "PreCombatMain",
    players: seats.map((_, id) => ({ ...nativePlayerDefaults, id, library: [], hand: id === 0 ? hand.map((card) => card.id) : [], graveyard: [] })),
    seat_order: seats.map((_, id) => id),
    objects: Object.fromEntries([...objects, ...hand, ...commanders].map((object) => [object.id, object])),
    battlefield: objects.map((object) => object.id), stack: [], exile: [], command_zone: commanders.map((object) => object.id), next_object_id: 9000,
    priority_player: 0, priority_passes: [], waiting_for: waitingFor, priority_passing_modes: { 0: "FullControl" },
  };
}

const VIEWER_CREATURE = '[data-testid="player-area-0"] [data-debug-label="Creatures"] [data-permanent-card]';

async function loadBoard(page: Page, seats = REPORTED, viewport = { width: 2000, height: 1273 }, preferences: Record<string, unknown> = {}) {
  await page.setViewportSize(viewport);
  // Reduced motion only settles the tilt springs sooner; the swing below is placed by hand, as the swing places it.
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  // The app's own defaults, but for the split view the report was taken in, no first-run hint and no sound, and Full Control:
  // the client sends its own passing mode after every restore, and under the default one the game would pass on by itself
  // from the step each state is placed at.
  await page.addInitScript((preferences) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", multiplayerBoardLayout: "split", multiplayerSplitLayoutNudgeDismissed: true,
        masterVolume: 0, sfxVolume: 0, musicVolume: 0, nativeEngineEnabled: false, priorityPassingMode: "FullControl",
        ...preferences,
      },
    }));
  }, preferences);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await page.getByRole("button", { name: "Dismiss", exact: true }).click({ timeout: 1500 }).catch(() => undefined);
  await settle(page);
}

/** Replaces the game state in place, from the in-game debug panel: the board stays mounted, as in a game. */
async function restore(page: Page, seats: Seat[], moment: Moment = {}) {
  await page.keyboard.press("Backquote");
  await page.getByPlaceholder("Paste GameState JSON...").fill(JSON.stringify(boardState(seats, moment)));
  await page.getByRole("button", { name: "Restore", exact: true }).click();
  await expect(page.getByText("State restored from import", { exact: true })).toBeVisible();
  await page.keyboard.press("Backquote");
  await expect(page.getByPlaceholder("Paste GameState JSON...")).toBeHidden();
  // The board shows the state: the viewer's creatures are turned exactly when they are tapped, and there are as many as placed.
  const tapped = page.locator(`${VIEWER_CREATURE}[data-tap-angle]`);
  if (moment.creaturesTapped) await expect(tapped.first()).toBeVisible();
  else await expect(tapped).toHaveCount(0);
}

/** The viewer's seat zoom ("" when unzoomed) and the widths its creatures and lands are drawn at. */
function viewerSeat(page: Page) {
  return page.evaluate(() => {
    const area = document.querySelector('[data-testid="player-area-0"]');
    if (!area) throw new Error("no viewer area");
    const seat = Array.from(area.querySelectorAll<HTMLElement>("*")).find((node) => node.style.getPropertyValue("--seat-zoom"));
    const widths = (selector: string) => Array.from(area.querySelectorAll(selector), (card) => Math.round(card.getBoundingClientRect().width));
    return {
      zoom: seat?.style.zoom ?? "",
      creatures: widths('[data-debug-label="Creatures"] [data-permanent-card]'),
      lands: widths('[data-debug-label="Lands"] [data-permanent-card]'),
    };
  });
}

/** Waits until nothing of the viewer's seat has changed for three seconds: the fit's looks are 900ms apart. */
async function settle(page: Page) {
  const snapshot = async () => JSON.stringify(await viewerSeat(page));
  let before = await snapshot();
  for (let still = 0, guard = 0; still < 3; guard++) {
    if (guard === 30) throw new Error(`the viewer's seat never settled: ${before}`);
    await page.waitForTimeout(1000);
    const after = await snapshot();
    still = after === before ? still + 1 : 0;
    before = after;
  }
}

/** Counts the seat fit's looks at the viewer's seat from now on. */
function countFitLooks(page: Page) {
  return page.evaluate(() => {
    const area = document.querySelector('[data-testid="player-area-0"]');
    if (!area) throw new Error("no viewer area");
    const view = window as unknown as { seatFitLooks: number; seatFitWatch?: MutationObserver };
    view.seatFitLooks = 0;
    view.seatFitWatch?.disconnect();
    // The fit sets data-seat-fit-probe for each synchronous look and takes it off again before this hears of it: count the
    // records of it being set (it had no value before).
    view.seatFitWatch = new MutationObserver((records) => {
      for (const record of records) if (record.oldValue === null) view.seatFitLooks++;
    });
    view.seatFitWatch.observe(area, { subtree: true, attributes: true, attributeOldValue: true, attributeFilter: ["data-seat-fit-probe"] });
  });
}
const fitLooks = (page: Page) => page.evaluate(() => (window as unknown as { seatFitLooks: number }).seatFitLooks);

/** Puts the viewer's first creature where a combat swing carries it, with the swing's own properties, or back. */
function swing(page: Page, at: string) {
  return page.evaluate(([selector, translate]) => {
    const card = document.querySelector<HTMLElement>(selector);
    if (!card) throw new Error("no viewer creature");
    // CardSlamAnimation.tsx: the swing writes translate, scale and rotate on the permanent itself.
    card.style.translate = translate;
    card.style.scale = translate ? "1.08 0.94" : "";
    card.style.rotate = translate ? "-6deg" : "";
  }, [VIEWER_CREATURE, at] as const);
}

test("a combat swing during the seat fit leaves the viewer's seat at full size, combat after combat", async ({ page }) => {
  test.setTimeout(300_000);
  await loadBoard(page);
  const before = await viewerSeat(page);
  expect(before.zoom).toBe("");
  expect(before.creatures.length).toBeGreaterThan(0);
  expect(before.lands).toHaveLength(6);

  const sizes: string[] = [];
  for (let combat = 1; combat <= 3; combat++) {
    // The attackers tap (the fit looks again) while one swings at the opponent above: up and to the right, past the top of the
    // viewer's seat.
    await countFitLooks(page);
    await swing(page, "160px -360px");
    await restore(page, REPORTED, { creaturesTapped: true, declaringAttackers: true });
    // The swing stays until the fit has looked at it, and over the look that confirms it.
    await expect.poll(() => fitLooks(page), { timeout: 20_000 }).toBeGreaterThan(1);
    await page.waitForTimeout(2000);
    await swing(page, "");
    // Combat is over and the creatures untap.
    await restore(page, REPORTED);
    await settle(page);
    const after = await viewerSeat(page);
    sizes.push(`combat ${combat}: zoom "${after.zoom}", creatures ${after.creatures.join("/")}, lands ${after.lands.join("/")}`);
    expect(after, sizes.join("; ")).toEqual(before);
  }

  // Then the board grows and goes back: it is drawn as it was.
  const grown: Seat[] = [{ lands: 10, creatures: 8, tokens: 6 }, REPORTED[1], REPORTED[2]];
  await restore(page, grown);
  await expect(page.locator(VIEWER_CREATURE)).not.toHaveCount(before.creatures.length);
  await settle(page);
  await restore(page, REPORTED);
  await settle(page);
  expect(await viewerSeat(page)).toEqual(before);
});

test("the seat fit's look sees a swinging card at its place in the layout, in the built stylesheet", async ({ page }) => {
  await loadBoard(page);
  await swing(page, "160px -360px");
  // The look itself, as useFitSeatZoom takes it: the seat carries data-seat-fit-probe while it measures. The production build's
  // minifier once folded these properties into `transform` and dropped them, so the swing still counted.
  const during = await page.evaluate((selector) => {
    const card = document.querySelector<HTMLElement>(selector);
    const seat = document.querySelector<HTMLElement>('[data-testid="player-area-0"] > [data-tap-through]');
    if (!card || !seat?.contains(card)) throw new Error("no viewer creature in its seat");
    seat.setAttribute("data-seat-fit-probe", "");
    try {
      const { translate, scale, rotate } = getComputedStyle(card);
      return { translate, scale, rotate };
    } finally {
      seat.removeAttribute("data-seat-fit-probe");
    }
  }, VIEWER_CREATURE);
  expect(during).toEqual({ translate: "none", scale: "none", rotate: "none" });
  // Outside the look the swing is drawn as it is.
  const drawn = await page.locator(VIEWER_CREATURE).first().evaluate((card) => getComputedStyle(card).translate);
  expect(drawn).toBe("160px -360px");
});

// Six players in a small window: the creature row of a crowded opponent folds to one card. The fold and the seat's zoom depend on
// each other, and small resizes used to throw the seat from one pair to another and back. Of the boards tried, only the one with
// full cards, an artifact and a commander did so at this size.
test("an opponent's creature row settles on one layout over twelve small resizes", async ({ page }) => {
  test.setTimeout(120_000);
  const crowded: Seat = { lands: 3, creatures: 4, tokens: 5, artifacts: 1, commander: true };
  const bare: Seat = { lands: 0, creatures: 1, tokens: 0 };
  const board = (opponent: Seat) => [{ lands: 0, creatures: 2, tokens: 0, artifacts: 1 }, opponent, bare, bare, bare, bare];
  await loadBoard(page, board(crowded), { width: 1280, height: 540 }, { battlefieldCardDisplay: "full_card", cardSize: "medium", animationSpeedMultiplier: 0 });
  const layout = () => page.getByTestId("player-area-1").evaluate((area) => {
    const seat = Array.from(area.querySelectorAll<HTMLElement>(":scope > *")).find((node) => !node.hasAttribute("data-seat-hold"))!;
    const isMeasured = area.querySelector(":scope > [data-seat-hold]") !== null;
    return `${isMeasured ? "measuring " : ""}${area.querySelector("[data-pile-layout]") ? "folded" : "spread out"} at ${Number(seat.style.zoom || 1).toFixed(2)}`;
  });
  /** The layout once nothing has changed for longer than the fit waits between its looks. */
  const settled = async () => {
    let before = await layout();
    for (let still = 0, guard = 0; still < 12; guard++) {
      if (guard === 100) throw new Error(`the seat never settled: ${before}`);
      await page.waitForTimeout(150);
      const after = await layout();
      still = after === before && !after.startsWith("measuring") ? still + 1 : 0;
      before = after;
    }
    return before;
  };
  const seen: string[] = [];
  for (let resize = 0; resize < 12; resize++) {
    await page.setViewportSize({ width: resize % 2 ? 1280 : 1284, height: 540 });
    seen.push(await settled());
  }
  // The two widths may differ a little in zoom, but not in what they show, and the seat is not left at its smallest size (0.35).
  const after = seen.slice(2);
  expect([...new Set(after.map((entry) => entry.split(" at ")[0]))], seen.join("; ")).toEqual(["folded"]);
  const zooms = after.map((entry) => Number(entry.split(" at ")[1]));
  expect(Math.max(...zooms) - Math.min(...zooms), seen.join("; ")).toBeLessThanOrEqual(0.05);
  expect(Math.min(...zooms), seen.join("; ")).toBeGreaterThan(0.5);

  await test.step("the row opens again once three creatures are left and the window is larger", async () => {
    await restore(page, board({ ...crowded, creatures: 3, tokens: 0 }));
    await page.setViewportSize({ width: 1280, height: 900 });
    expect(await settled()).toMatch(/^spread out/);
  });
  await test.step("and ends as before when the board and the window go back", async () => {
    await page.setViewportSize({ width: 1280, height: 540 });
    await restore(page, board(crowded));
    expect(await settled()).toBe(seen.at(-1));
  });
  await test.step("the folded row stays inside its seat on a phone with the log open", async () => {
    await page.setViewportSize({ width: 320, height: 700 });
    await expect(page.getByRole("region", { name: "Game log panel", exact: true })).toBeVisible();
    expect(await settled()).toMatch(/^folded/);
    const below = await page.getByTestId("player-area-1").evaluate((area) => {
      const seat = Array.from(area.querySelectorAll<HTMLElement>(":scope > *")).find((node) => !node.hasAttribute("data-seat-hold"))!;
      const card = area.querySelector("[data-pile-layout] [data-permanent-card]")!.getBoundingClientRect();
      return card.bottom - seat.parentElement!.getBoundingClientRect().bottom;
    });
    expect(below, "px of the front card below its seat").toBeLessThanOrEqual(1);
  });
});
