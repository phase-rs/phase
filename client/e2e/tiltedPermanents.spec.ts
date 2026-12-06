// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// Tapped (tilted) permanents must stay inside their own row: no painted overlap with a neighbour, nothing outside the window, and every
// land of a seat on one line (tapped or not). Before the fix a row reserved nothing for the tilt: a 17-degree card paints about a tenth of
// its width past its layout slot, past the 8px gap, into the next card and past the window's left edge (the viewer's own first land).
//
// State: the shipped Load Game State UI and the real WASM adapter; native defaults come from the serialized adapter contracts. Names,
// costs, types, stats and Oracle text are the printed ones; only the typed ability arrays are dropped (this spec asserts layout).
function readContract(name: string): Record<string, unknown> {
  const value: unknown = JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8"));
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${name} is not an object`);
  return Object.fromEntries(Object.entries(value));
}
const envelope = readContract("state_update.json");
const nativeDefaults = (() => {
  const data = envelope.data;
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
const land = (name: string, subtypes: string[], supertypes: string[], oracle_text: string | null) => ({
  name, mana_cost: { type: "NoCost" }, card_type: { supertypes, core_types: ["Land"], subtypes },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text, ...noAbilities,
});
const creature = (name: string, generic: number, shards: string[], subtypes: string[], power: number, toughness: number, oracle_text: string | null, supertypes: string[] = []) => ({
  name, mana_cost: { type: "Cost", generic, shards }, card_type: { supertypes, core_types: ["Creature"], subtypes },
  power: { type: "Fixed", value: power }, toughness: { type: "Fixed", value: toughness }, loyalty: null, defense: null, oracle_text, ...noAbilities,
});
const database = {
  island: land("Island", ["Island"], ["Basic"], "({T}: Add {U}.)"),
  swamp: land("Swamp", ["Swamp"], ["Basic"], "({T}: Add {B}.)"),
  "restless reef": land("Restless Reef", [], [],
    "This land enters tapped.\n{T}: Add {U} or {B}.\n{2}{U}{B}: Until end of turn, this land becomes a 4/4 blue and black Shark creature with deathtouch. It's still a land.\nWhenever this land attacks, target player mills four cards."),
  "grizzly bears": creature("Grizzly Bears", 1, ["Green"], ["Bear"], 2, 2, null),
  "llanowar elves": creature("Llanowar Elves", 0, ["Green"], ["Elf", "Druid"], 1, 1, "{T}: Add {G}."),
  "serra angel": creature("Serra Angel", 3, ["White", "White"], ["Angel"], 4, 4, "Flying, vigilance"),
  "savannah lions": creature("Savannah Lions", 0, ["White"], ["Cat"], 2, 1, null),
  "mother of runes": creature("Mother of Runes", 0, ["White"], ["Human", "Cleric"], 1, 1,
    "{T}: Target creature you control gains protection from the color of your choice until end of turn."),
  "elvish mystic": creature("Elvish Mystic", 0, ["Green"], ["Elf", "Druid"], 1, 1, "{T}: Add {G}."),
  "wall of omens": creature("Wall of Omens", 1, ["White"], ["Wall"], 0, 4, "Defender\nWhen this creature enters, draw a card."),
  "birds of paradise": creature("Birds of Paradise", 0, ["Green"], ["Bird"], 0, 1, "Flying\n{T}: Add one mana of any color."),
  "sol ring": {
    name: "Sol Ring", mana_cost: { type: "Cost", generic: 1, shards: [] },
    card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "{T}: Add {C}{C}.", ...noAbilities,
  },
};
type Key = keyof typeof database;

type Layout = "focused" | "split";
type Setup = {
  seats: 2 | 3 | 4; layout: Layout; display: "art_crop" | "full_card"; tapRotation: "mtga" | "classic";
  /** Creatures per seat (every second one tapped, a Thopter token among them). */
  creatures: number; /** Extra rows of trouble: a tapped melded card, a tapped identical-card group (staggered, or expanded by its control), two-headed giant, spells on the stack. */ extras?: { meld?: boolean; group?: "staggered" | "expanded"; twoHG?: boolean; stack?: boolean }; /** "alternate" (default): every second creature and the lands but one tapped; "none"/"all" for the reflow check. */ tapped?: "alternate" | "none" | "all"; cardSize?: "small" | "medium" | "large"; /** Real spring animation instead of reduced motion. */ motion?: boolean; log?: "open" | "closed";
};

const creatureKeys: Key[] = ["serra angel", "grizzly bears", "llanowar elves", "savannah lions", "mother of runes", "birds of paradise", "elvish mystic", "wall of omens"];
const landKeys: Key[] = ["island", "swamp", "restless reef"];

function boardObject(key: Key, id: number, owner: number, overrides: Record<string, unknown> = {}) {
  const card = database[key];
  const power = "power" in card && card.power ? card.power.value : null;
  const toughness = "toughness" in card && card.toughness ? card.toughness.value : null;
  return {
    ...nativeObjectDefaults, id, card_id: id, owner, controller: owner, zone: "Battlefield",
    name: card.name, base_name: card.name, card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost, power, base_power: power, toughness, base_toughness: toughness,
    loyalty: null, base_loyalty: null, color: [], base_color: [], keywords: [], base_keywords: [], abilities: [], base_abilities: [],
    trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
    replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1, entered_battlefield_turn: 0, ...overrides,
  };
}

function boardState({ seats, creatures, tapped: mode = "alternate", extras = {} }: Setup) {
  const isTapped = (alternate: boolean) => (mode === "all" ? true : mode === "none" ? false : alternate);
  const objects: ReturnType<typeof boardObject>[] = [];
  let nextId = 100;
  for (let seat = 0; seat < seats; seat++) {
    // Distinct lands, the middle one untapped: identical permanents would form a staggered stack by design.
    landKeys.forEach((key, index) => objects.push(boardObject(key, nextId++, seat, { tapped: isTapped(index !== 1) })));
    objects.push(boardObject("sol ring", nextId++, seat));
    if (extras.meld) {
      // CR 701.42a: a melded permanent is one oversized object (1.4x), keyed on merge_kind.
      objects.push(boardObject("serra angel", nextId++, seat, { name: "Brisela, Voice of Nightmares", base_name: "Brisela, Voice of Nightmares", merge_kind: "Meld", merged_components: [], tapped: isTapped(true), power: 9, base_power: 9, toughness: 10, base_toughness: 10 }));
    }
    if (extras.group) {
      // Identical permanents group: a staggered pile (or an expanded row of cards, after the group control is used).
      for (let copy = 0; copy < 3; copy++) objects.push(boardObject("savannah lions", nextId++, seat, { tapped: isTapped(true) }));
    }
    for (let index = 0; index < creatures; index++) {
      const tapped = isTapped(index % 2 === 1);
      if (index === 2) {
        const thopterTypes = { supertypes: [], core_types: ["Artifact", "Creature"], subtypes: ["Thopter"] };
        objects.push(boardObject("grizzly bears", nextId++, seat, {
          name: "Thopter", base_name: "Thopter", is_token: true, tapped, power: 1, base_power: 1, toughness: 1, base_toughness: 1,
          card_types: thopterTypes, base_card_types: thopterTypes, keywords: ["Flying"], base_keywords: ["Flying"],
        }));
      } else {
        objects.push(boardObject(creatureKeys[index % creatureKeys.length], nextId++, seat, { tapped }));
      }
    }
  }
  const stackObjects = extras.stack ? [boardObject("serra angel", nextId++, 0, { zone: "Stack" }), boardObject("grizzly bears", nextId++, 0, { zone: "Stack" })] : [];
  const all = [...objects, ...stackObjects];
  const formatConfig = extras.twoHG
    ? { ...nativeDefaults.format_config as Record<string, unknown>, format: "TwoHeadedGiant", team_based: true, min_players: 4, max_players: 4, starting_life: 30 }
    : nativeDefaults.format_config;
  return {
    ...nativeDefaults,
    format_config: formatConfig,
    rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    players: Array.from({ length: seats }, (_, id) => ({ ...nativePlayerDefaults, id, library: [], hand: [], graveyard: [] })),
    seat_order: Array.from({ length: seats }, (_, id) => id),
    objects: Object.fromEntries(all.map((object) => [object.id, object])),
    battlefield: objects.map((object) => object.id),
    stack: stackObjects.map((object) => ({ id: object.id, source_id: object.id, controller: 0, kind: { type: "Spell", data: { card_id: object.id, actual_mana_spent: 4 } } })), exile: [], command_zone: [], next_object_id: 5000,
    priority_player: 0, priority_passes: [],
    waiting_for: { type: "Priority", data: { player: 0 } },
    priority_passing_modes: { 0: "FullControl" },
  };
}

async function loadBoard(page: Page, setup: Setup) {
  if (!setup.motion) await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript(({ display, tapRotation, layout, cardSize, log, motion }) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", cardSize, multiplayerBoardLayout: layout, multiplayerSplitLayoutNudgeDismissed: true,
        animationSpeedMultiplier: motion ? 1 : 0, masterVolume: 0, sfxVolume: 0, musicVolume: 0,
        battlefieldCardDisplay: display, tapRotation, logPanelLastChoice: log,
        cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false, priorityPassingMode: "FullControl",
      },
    }));
  }, { display: setup.display, tapRotation: setup.tapRotation, layout: setup.layout, cardSize: setup.cardSize ?? "medium", log: setup.log ?? "closed", motion: setup.motion ?? false });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(setup)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  // Motion runs sample the board while it mounts and the tilt springs settle: the caller starts measuring at once.
  if (setup.motion) return;
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await page.getByRole("button", { name: "Dismiss", exact: true }).click({ timeout: 1500 }).catch(() => undefined);
  await page.waitForTimeout(1200);
  if (setup.extras?.group === "expanded") {
    // Expand every identical-card group with its own control, as a player would.
    // Each click re-renders the board, so take the first remaining control until none is left (a DOM click: the badge can sit under
    // a neighbour in a small pane, and the player's own click is not what is under test).
    for (let guard = 0; guard < 12; guard++) {
      const clicked = await page.evaluate(() => {
        const control = Array.from(document.querySelectorAll("button")).find((button) => /^Expand .* group$/.test(button.getAttribute("aria-label") ?? ""));
        control?.click();
        return Boolean(control);
      });
      if (!clicked) break;
      await page.waitForTimeout(150);
    }
    await page.waitForTimeout(600);
  }
}

/** Per seat: how many permanents were measured, painted overlaps (true rotated rectangles, separating-axis penetration deeper than
 * 1.5px), permanents outside the window, and the centre-y spread of that seat's lands. The layout size comes from the painted box and
 * the tap angle because the fitted opponent rows use CSS zoom, which offsetWidth ignores. */
function measureSeats(page: Page, sampleMs = 0) {
  return page.evaluate(async (sampleMs) => {
    type Box = { cx: number; cy: number; ax: number[]; ay: number[]; hw: number; hh: number };
    const box = (card: Element): Box => {
      const rect = card.getBoundingClientRect();
      const rotated = card.hasAttribute("data-tap-angle") ? card : card.querySelector("[data-tap-angle]");
      const angle = ((rotated ? Number(rotated.getAttribute("data-tap-angle")) : 0) * Math.PI) / 180;
      const cos = Math.cos(angle), sin = Math.sin(angle), det = cos * cos - sin * sin;
      const w = Math.abs(det) > 0.05 ? Math.abs((rect.width * cos - rect.height * sin) / det) : (rotated as HTMLElement | null)?.offsetWidth ?? rect.width;
      const h = Math.abs(det) > 0.05 ? Math.abs((rect.height * cos - rect.width * sin) / det) : (rotated as HTMLElement | null)?.offsetHeight ?? rect.height;
      return { cx: (rect.left + rect.right) / 2, cy: (rect.top + rect.bottom) / 2, ax: [cos, sin], ay: [-sin, cos], hw: w / 2, hh: h / 2 };
    };
    const penetration = (p: Box, q: Box) => {
      let min = Infinity;
      for (const axis of [p.ax, p.ay, q.ax, q.ay]) {
        const radius = (o: Box) => Math.abs(axis[0] * o.ax[0] + axis[1] * o.ax[1]) * o.hw + Math.abs(axis[0] * o.ay[0] + axis[1] * o.ay[1]) * o.hh;
        min = Math.min(min, radius(p) + radius(q) - Math.abs((q.cx - p.cx) * axis[0] + (q.cy - p.cy) * axis[1]));
      }
      return min;
    };
    const snapshot = () => {
    const seatResults = Array.from(document.querySelectorAll('[data-testid^="player-area-"]')).map((area) => {
      // A creature row that cannot fit its band scrolls (by design). Cards are not exempt: every card is measured wherever it sits in
      // its scroller, a pair counts when both are inside the same scroller or both are visible, and a card cut by its scroller only
      // counts against a card outside it where the VISIBLE part of that card (clipped to the scroller) overlaps it. A scroller itself
      // must lie inside the window.
      const scrollerOf = (card: Element) => {
        for (let a = card.parentElement; a && a !== document.documentElement; a = a.parentElement) {
          const css = getComputedStyle(a);
          if ((css.overflowY === "auto" || css.overflowY === "scroll") && a.scrollHeight > a.clientHeight + 1) return a;
        }
        return null;
      };
      const cards = Array.from(area.querySelectorAll("[data-permanent-card]")).filter((card) => card.getBoundingClientRect().width > 0);
      const scrollers = cards.map(scrollerOf);
      const visibleRect = (index: number) => {
        const rect = cards[index].getBoundingClientRect();
        const scroller = scrollers[index];
        if (!scroller) return rect;
        const b = scroller.getBoundingClientRect();
        return { left: Math.max(rect.left, b.left), right: Math.min(rect.right, b.right), top: Math.max(rect.top, b.top), bottom: Math.min(rect.bottom, b.bottom) };
      };
      const boxes = cards.map(box);
      // Members of a staggered pile overlap by design (each is offset a few px from the last): they share one pile wrapper.
      const pileOf = (card: Element) => {
        const slot = card.parentElement;
        return slot && slot.classList.contains("absolute") && slot.style.left !== "" ? slot.parentElement : null;
      };
      const overlaps: string[] = [];
      for (let i = 0; i < boxes.length; i++) for (let j = i + 1; j < boxes.length; j++) {
        const pile = pileOf(cards[i]);
        if (pile && pile === pileOf(cards[j])) continue;
        const depth = penetration(boxes[i], boxes[j]);
        if (depth <= 0.25) continue;
        if (scrollers[i] !== scrollers[j]) {
          // Different scrollers (or one free card): only the visible parts can collide.
          const p = visibleRect(i), q = visibleRect(j);
          if (Math.min(p.right, q.right) - Math.max(p.left, q.left) <= 0.5 || Math.min(p.bottom, q.bottom) - Math.max(p.top, q.top) <= 0.5) continue;
        }
        overlaps.push(`${cards[i].getAttribute("aria-label") ?? cards[i].textContent?.slice(0, 12)} / ${cards[j].getAttribute("aria-label") ?? cards[j].textContent?.slice(0, 12)} by ${Math.round(depth * 10) / 10}px`);
      }
      const outside = cards.filter((_card, index) => {
        const scroller = scrollers[index];
        // A scroller must itself be inside the window; a free card must be inside entirely.
        const frame = scroller ? scroller.getBoundingClientRect() : cards[index].getBoundingClientRect();
        return frame.left < -0.5 || frame.top < -0.5 || frame.right > innerWidth + 0.5 || frame.bottom > innerHeight + 0.5;
      }).length;
      const landCentres = cards
        .filter((card) => ["Island", "Swamp", "Restless Reef"].some((name) => (card.textContent ?? "").startsWith(name)))
        // Lands sit on one line when their layout slots share a baseline: cards are bottom-aligned in the row (self-end), so taller
        // cards (Restless Reef) have a different centre by half the height difference. The layout bottom is the centre plus the
        // layout half-height, independent of the tilt.
        .map((card) => { const b = box(card); return b.cy + b.hh; });
      // Lands that wrapped onto several lines are lines, not misalignment: only a spread smaller than half a land counts as "one line".
      const spread = landCentres.length ? Math.max(...landCentres) - Math.min(...landCentres) : 0;
      const landHeight = Math.max(0, ...cards
        .filter((card) => ["Island", "Swamp", "Restless Reef"].some((name) => (card.textContent ?? "").startsWith(name)))
        .map((card) => box(card).hh * 2));
      return {
        seat: area.getAttribute("data-testid"), count: cards.length, overlaps, outside,
        lands: landCentres.length, landSpread: spread < landHeight / 2 ? spread : 0,
      };
    });
    return seatResults;
    };
    // sampleMs > 0: sample every animation frame for that long and keep the worst frame of every seat (spring overshoot while tilting).
    if (sampleMs === 0) return snapshot();
    const end = performance.now() + sampleMs;
    let worst = snapshot();
    while (performance.now() < end) {
      await new Promise((resolve) => requestAnimationFrame(resolve));
      const now = snapshot();
      worst = worst.length !== now.length ? now : worst.map((seat, index) => (now[index].overlaps.length + now[index].outside > seat.overlaps.length + seat.outside ? now[index] : seat));
    }
    return worst;
  }, sampleMs);
}

const sizes = {
  phone: { width: 390, height: 844 },
  ipad: { width: 1024, height: 768 },
  desktop: { width: 1440, height: 900 },
  wide: { width: 2000, height: 1212 },
};
const cases: { name: string; viewport: { width: number; height: number }; setup: Setup; seats: number }[] = [];
for (const display of ["art_crop", "full_card"] as const) {
  for (const [sizeName, viewport] of Object.entries(sizes)) {
    for (const [seats, layout] of [[2, "focused"], [3, "focused"], [4, "focused"], [4, "split"]] as const) {
      for (const tapped of ["alternate", "all"] as const) for (const creatures of [1, 4, 8]) {
        cases.push({
          name: `${sizeName} ${seats} seats ${layout}, ${display}, ${creatures} creatures, ${tapped} tapped`, viewport, seats,
          setup: { seats, layout, display, tapRotation: "mtga", creatures, tapped, log: sizeName === "wide" ? "open" : "closed" },
        });
      }
    }
  }
  // Classic (90-degree) taps and the Card Size ends.
  cases.push({ name: `desktop 2 seats, ${display}, classic taps, 6 creatures`, viewport: sizes.desktop, seats: 2, setup: { seats: 2, layout: "focused", display, tapRotation: "classic", creatures: 6 } });
  cases.push({ name: `ipad 4 seats split, ${display}, Card Size large, 6 creatures`, viewport: sizes.ipad, seats: 4, setup: { seats: 4, layout: "split", display, tapRotation: "mtga", creatures: 6, cardSize: "large" } });
}

// Trouble the plain matrix does not reach: a melded card (1.4x), identical-card groups (staggered and expanded), two-headed giant
// (team seats), and spells on the stack beside the board.
for (const display of ["art_crop", "full_card"] as const) {
  for (const [sizeName, viewport] of Object.entries(sizes)) {
    for (const tapped of ["alternate", "all"] as const) {
      const base = { display, tapRotation: "mtga" as const, creatures: 4, tapped, log: sizeName === "wide" ? "open" as const : "closed" as const };
      const add = (name: string, seats: 2 | 3 | 4, layout: Layout, extras: NonNullable<Setup["extras"]>) =>
        cases.push({ name: `${sizeName} ${name}, ${display}, ${tapped} tapped`, viewport, seats, setup: { ...base, seats, layout, extras } });
      add("2 seats focused with a melded card", 2, "focused", { meld: true });
      add("4 seats split with a melded card", 4, "split", { meld: true });
      add("3 seats focused with a staggered group", 3, "focused", { group: "staggered" });
      add("2 seats focused with an expanded group", 2, "focused", { group: "expanded" });
      add("4 seats split with an expanded group", 4, "split", { group: "expanded" });
      add("2HG focused", 4, "focused", { twoHG: true });
      add("2HG split", 4, "split", { twoHG: true });
    }
  }
}

for (const scenario of cases) {
  test(`${scenario.name}: tilted permanents never overlap a neighbour, leave the window, or break a land row`, async ({ page }) => {
    await page.setViewportSize(scenario.viewport);
    await loadBoard(page, scenario.setup);
    const seats = await measureSeats(page);
    // Presence: the focused layout mounts the viewer and one opponent, the split overview every seat.
    expect(seats).toHaveLength(scenario.setup.layout === "split" ? scenario.seats : 2);
    for (const seat of seats) {
      // 3 lands + Sol Ring + the creatures (a collapsed group still shows its representative card, so counts are a floor).
      expect(seat.count, `${seat.seat} mounted permanents`).toBeGreaterThanOrEqual(4);
      expect(seat.lands, `${seat.seat} lands measured`).toBe(3);
      expect(seat.overlaps, `${seat.seat} painted overlaps`).toEqual([]);
      expect(seat.outside, `${seat.seat} permanents outside the window`).toBe(0);
      expect(seat.landSpread, `${seat.seat} lands on one line`).toBeLessThanOrEqual(1);
    }
  });
}

// Untapped boards are laid out exactly as before the tilt fix: only a tapped card's own slot grows. Same board all untapped: the gap
// between neighbouring creature cards is the row's 8px (gap-2), at every size, so nothing is sparser than it was.
for (const [name, viewport, seats, layout] of [
  ["desktop 2 seats", sizes.desktop, 2, "focused"], ["ipad 3 seats", sizes.ipad, 3, "focused"], ["wide 2 seats", sizes.wide, 2, "focused"],
] as const) {
  test(`${name}: an untapped creature row keeps its 8px gaps`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await loadBoard(page, { seats, layout, display: "art_crop", tapRotation: "mtga", creatures: 4, tapped: "none" });
    const gaps = await page.evaluate(() => Array.from(document.querySelectorAll('[data-debug-label="Creatures"], [data-debug-label="Opp Creatures"]')).map((row) => {
      const cards = Array.from(row.querySelectorAll("[data-permanent-card]")).map((card) => card.getBoundingClientRect()).sort((a, b) => a.left - b.left);
      return cards.slice(1).map((rect, index) => Math.round((rect.left - cards[index].right) * 10) / 10);
    }));
    expect(gaps.flat().length).toBeGreaterThan(0);
    for (const gap of gaps.flat()) expect(gap).toBeCloseTo(8, 0);
  });
}

// Hit areas are unchanged by the tilt reserve: a tapped (tilted) card is hit anywhere inside its rotated rectangle, by mouse and by
// touch, and the point just outside a corner (inside the old bounding box) is not that card. The probe points are derived from the
// painted box and the tap angle, as in measureSeats.
for (const [name, viewport, hasTouch] of [["desktop mouse", sizes.desktop, false], ["ipad touch", sizes.ipad, true]] as const) {
  test.describe(`${name}`, () => {
    test.use({ hasTouch });
    test(`a tilted creature is hit inside its rotated rectangle and not at its bounding-box corner`, async ({ page }) => {
      await page.setViewportSize(viewport);
      await loadBoard(page, { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 4 });
      const probes = await page.evaluate(() => {
        // Tapped creature of the viewer (player-area-0): the second creature is tapped (index 1).
        const cards = Array.from(document.querySelectorAll('[data-testid="player-area-0"] [data-permanent-card][data-tap-angle]'))
          .filter((card) => !["Island", "Swamp", "Restless Reef"].some((land) => (card.textContent ?? "").startsWith(land)));
        const card = cards[0];
        const rect = card.getBoundingClientRect();
        const angle = (Number(card.getAttribute("data-tap-angle")) * Math.PI) / 180;
        const cos = Math.cos(angle), sin = Math.sin(angle), det = cos * cos - sin * sin;
        const w = (rect.width * cos - rect.height * sin) / det, h = (rect.height * cos - rect.width * sin) / det;
        const cx = (rect.left + rect.right) / 2, cy = (rect.top + rect.bottom) / 2;
        // A point 6px inside each rotated corner, and the bounding-box corner 2px inside the box (outside the rotated rectangle).
        const inside = [[-1, -1], [1, -1], [-1, 1], [1, 1], [0, 0]].map(([sx, sy]) => {
          const lx = sx * (w / 2 - 6), ly = sy * (h / 2 - 6);
          return [cx + lx * cos - ly * sin, cy + lx * sin + ly * cos];
        });
        const outside = [[rect.left + 2, rect.top + 2], [rect.right - 2, rect.bottom - 2]];
        const id = card.getAttribute("data-permanent-card");
        const hit = ([x, y]: number[]) => document.elementFromPoint(x, y)?.closest("[data-permanent-card]")?.getAttribute("data-permanent-card") ?? null;
        return { id, inside: inside.map((p) => ({ p, hit: hit(p) })), outside: outside.map((p) => ({ p, hit: hit(p) })) };
      });
      for (const probe of probes.inside) expect(probe.hit, `inside point ${probe.p}`).toBe(probes.id);
      for (const probe of probes.outside) expect(probe.hit, `bounding-box corner ${probe.p}`).not.toBe(probes.id);
      // The input path itself: a click (mouse) or tap (touch) at a probe point lands on the card.
      await page.evaluate(() => {
        (window as unknown as { __down: string[] }).__down = [];
        window.addEventListener("pointerdown", (event) => {
          (window as unknown as { __down: string[] }).__down.push((event.target as Element).closest("[data-permanent-card]")?.getAttribute("data-permanent-card") ?? "none");
        }, true);
      });
      const [x, y] = probes.inside[0].p;
      if (hasTouch) await page.touchscreen.tap(x, y); else await page.mouse.click(x, y);
      expect(await page.evaluate(() => (window as unknown as { __down: string[] }).__down[0])).toBe(probes.id);
    });
  });
}

// Spring overshoot: the tilt animates with a spring that peaks past the resting angle. Sample every frame while an all-tapped board
// settles with real motion and require that no frame shows a painted overlap or a card outside the window.
for (const [name, viewport] of [["desktop", sizes.desktop], ["ipad", sizes.ipad]] as const) {
  test(`${name}: no frame of the tilt spring overlaps a neighbour or leaves the window`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await loadBoard(page, { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 6, tapped: "all", motion: true });
    const worst = await measureSeats(page, 3000);
    expect(worst.length).toBeGreaterThan(0);
    for (const seat of worst) {
      expect(seat.overlaps, `${seat.seat} painted overlaps while settling`).toEqual([]);
      expect(seat.outside, `${seat.seat} outside the window while settling`).toBe(0);
    }
  });
}

// The stack panel is a floating overlay (it takes no layout space): the same board lays out identically with spells on the stack, so a
// stack neighbour cannot push a tilted card into anything. Card rectangles with and without a stack are compared.
for (const [name, viewport] of [["phone", sizes.phone], ["ipad", sizes.ipad], ["desktop", sizes.desktop]] as const) {
  test(`${name}: spells on the stack move no battlefield card`, async ({ page }) => {
    await page.setViewportSize(viewport);
    const rects = () => page.evaluate(() => Array.from(document.querySelectorAll("[data-permanent-card]"))
      .filter((card) => card.getBoundingClientRect().width > 0)
      .map((card) => { const r = card.getBoundingClientRect(); return [card.textContent?.slice(0, 10), Math.round(r.left), Math.round(r.top), Math.round(r.width), Math.round(r.height)]; }));
    await loadBoard(page, { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 6 });
    const without = await rects();
    await page.goto("about:blank");
    await loadBoard(page, { seats: 2, layout: "focused", display: "art_crop", tapRotation: "mtga", creatures: 6, extras: { stack: true } });
    await expect(page.locator("[data-stack-entry]").first()).toBeVisible();
    expect(await rects()).toEqual(without);
  });
}
