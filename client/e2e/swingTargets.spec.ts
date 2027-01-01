// Browser callbacks need DOM types in the Node-side e2e project.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

/** Room between an arrow's tip and the plate it points at, at size 1: PLATE_GAP in arrowGeometry.ts. */
const PLATE_GAP = 4;
/** Yargle's 9 power picks the colossal strike band: ms from the start of the swing to contact at pace 1
 *  (COMBAT_STRIKE_BANDS in client/src/animation/combatStrike.ts). */
const SWING_FLIGHT_MS = 700;
/** An arrow fades over 150 ms and advances at most 50 ms in one painted frame (FADE_MS and LONGEST_FRAME_MS in
 *  ArrowStage.ts). With this much of that in the frames of a swing, it has had all it needs to be gone, in ms. */
const FADE_ROOM_MS = 200;
/** How far from a place the card must be to count as somewhere else, in px. */
const MOVED_PX = 8;

// An attack that connects swings the attacking card at the player it attacked. The board is restored through the shipped Load Game
// State UI into the real WASM engine, blocks already declared; one pass reaches combat damage, and the swing the engine's own
// events start is followed frame by frame. The card draws back before it strikes: at the edge of the board it must not leave the
// screen. The swing must end on the attacked player's life total; the attack's arrow must stop at the HUD plate's edge aiming at
// that life total, or at the top edge of the viewer's bar above the life total when the viewer is attacked.
// Grizzly Bears' printed characteristics: https://api.scryfall.com/cards/named?exact=Grizzly%20Bears
const contract = (name: string) =>
  JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8")) as Record<string, unknown>;
const native = (contract("state_update.json") as { data: { state: Record<string, unknown> & { players: Record<string, unknown>[] } } }).data.state;
const objectDefaults = contract("game_object.json");
const noAbilities = { abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [] as string[] };
const database = {
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: { type: "Fixed", value: 2 }, toughness: { type: "Fixed", value: 2 },
    loyalty: null, defense: null, oracle_text: null, ...noAbilities,
  },
  // https://api.scryfall.com/cards/named?exact=Yargle%2C%20Glutton%20of%20Urborg
  "yargle, glutton of urborg": {
    name: "Yargle, Glutton of Urborg", mana_cost: { type: "Cost", generic: 4, shards: ["Black"] },
    card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Frog", "Spirit"] },
    power: { type: "Fixed", value: 9 }, toughness: { type: "Fixed", value: 3 },
    loyalty: null, defense: null, oracle_text: null, ...noAbilities,
  },
  // https://api.scryfall.com/cards/named?exact=Fencing%20Ace
  "fencing ace": {
    name: "Fencing Ace", mana_cost: { type: "Cost", generic: 1, shards: ["White"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Human", "Soldier"] },
    power: { type: "Fixed", value: 1 }, toughness: { type: "Fixed", value: 1 },
    loyalty: null, defense: null, ...noAbilities, keywords: ["DoubleStrike"],
    oracle_text: "Double strike (This creature deals both first-strike and regular combat damage.)",
  },
  forest: {
    name: "Forest", mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)", ...noAbilities,
  },
};
const attackerOf = (seat: number) => 100 + seat * 100;

function object(id: number, owner: number, key: keyof typeof database, overrides: Record<string, unknown> = {}) {
  const card = database[key];
  const power = card.power?.value ?? null;
  const toughness = card.toughness?.value ?? null;
  return {
    ...objectDefaults, id, card_id: id, owner, controller: owner, zone: "Battlefield",
    name: card.name, base_name: card.name, card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost, power, base_power: power, toughness, base_toughness: toughness,
    loyalty: null, base_loyalty: null, color: [], base_color: [],
    keywords: card.keywords, base_keywords: card.keywords, abilities: [], base_abilities: [],
    trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
    replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1, entered_battlefield_turn: 0, ...overrides,
  };
}

function board(seats: number, creatures: number, attacking: number, defending: number, attacker: keyof typeof database = "yargle, glutton of urborg") {
  const all = Array.from({ length: seats }, (_, id) => id);
  const objects = all.flatMap((seat) => [
    // The attacker hits hardest: the heaviest strike draws back the furthest. Counters keep every Bear its own card.
    ...Array.from({ length: creatures }, (_, index) => object(attackerOf(seat) + index, seat, index === 0 ? attacker : "grizzly bears", {
      counters: index > 0 ? { charge: index } : {}, tapped: seat === attacking && index === 0,
    })),
    ...Array.from({ length: 4 }, (_, index) => object(180 + seat * 100 + index, seat, "forest")),
  ]);
  return {
    ...native, rng_seed: 1, turn_number: 3, active_player: attacking, phase: "DeclareBlockers",
    players: all.map((id) => ({ ...native.players[0], id, life: 20, library: [], hand: [], graveyard: [] })),
    seat_order: all, objects: Object.fromEntries(objects.map((entry) => [entry.id, entry])),
    battlefield: objects.filter((entry) => entry.zone === "Battlefield").map((entry) => entry.id),
    stack: [], exile: [], command_zone: [], next_object_id: 5000,
    combat: {
      attackers: [{ object_id: attackerOf(attacking), defending_player: defending, attack_target: { type: "Player", data: defending }, band_id: null, blocked: false }],
      blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: all.filter((id) => id !== attacking),
      pending_blocker_declaration_events: [], damage_assignments: {}, first_strike_done: false, damage_step_index: null,
      pending_damage: [], regular_damage_done: false,
    },
    // Every other seat has passed: the viewer's pass ends the declare blockers step.
    priority_player: 0, priority_passes: all.filter((id) => id !== 0), priority_pass_count: seats - 1,
    waiting_for: { type: "Priority", data: { player: 0 } },
    priority_passing_modes: Object.fromEntries(all.map((id) => [id, "FullControl"])),
  };
}

async function load(page: Page, layout: "focused" | "split", log: "open" | "closed", state: unknown) {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript(({ layout, log }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: {
      language: "en", cardSize: "medium", multiplayerBoardLayout: layout, multiplayerSplitLayoutNudgeDismissed: true,
      battlefieldCardDisplay: "art_crop", tapRotation: "mtga", animationSpeedMultiplier: 1, masterMuted: true,
      masterVolume: 0, sfxVolume: 0, musicVolume: 0, cardPreviewMode: "shift", boardBackground: "none",
      nativeEngineEnabled: false, priorityPassingMode: "FullControl", logPanelLastChoice: log,
      dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true, telemetryEnabled: false,
    } }));
  }, { layout, log });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
}

interface Box { left: number; top: number; right: number; bottom: number }
interface Frame extends Box { t: number; x: number; y: number; out: number }
/** One frame: whether a card swings in it, and how strong the strongest attack arrow is. */
interface ArrowFrame { swings: boolean; arrow: number }

/** Records the card that swings, frame by frame: its middle, and how much of its width or height is off the window. */
async function followSwing(page: Page) {
  await page.evaluate((FADE_ROOM_MS) => {
    const path: Frame[] = [];
    const arrows: ArrowFrame[] = [];
    const painted: number[] = [];
    const ends: boolean[] = [];
    Object.assign(window, { swing: path, arrowsSeen: arrows, swingStarted: 0, swingEnds: ends });
    const strongest = () => Math.max(0, ...Array.from(document.querySelectorAll("[data-arrow-key*='->']"), (arrow) => {
      const { opacity, visibility } = getComputedStyle(arrow);
      return visibility === "visible" ? Number(opacity) : 0;
    }));
    // When a swing begins and ends, told by the mark it puts on the card and takes off again: no frame has to run for it.
    let swinging = false;
    let since = 0;
    new MutationObserver(() => {
      const now = Boolean(document.querySelector("[data-slamming]"));
      if (now && !swinging) (window as unknown as { swingStarted: number }).swingStarted ||= performance.now();
      if (now && !swinging) since = performance.now();
      // The arrow has made way by now. It fades at most a third in one painted frame, so only a host that painted
      // few frames during this swing may still show that last third. The first gap, the swing setting up, is left out.
      if (swinging && !now) {
        const times = [since, ...painted.filter((time) => time > since), performance.now()];
        const room = times.slice(2).reduce((sum, time, index) => sum + Math.min(50, time - times[index + 1]), 0);
        const limit = room >= FADE_ROOM_MS ? 0.01 : 0.34;
        const strength = strongest();
        console.log(`arrow limit ${limit} as a swing ended: ${Math.round(room)} ms of fading in its frames, arrow at ${strength.toFixed(2)}`);
        ends.push(strength > limit);
      }
      swinging = now;
    }).observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["data-slamming"] });
    const started = performance.now();
    const look = () => {
      painted.push(performance.now());
      // Either form marks the moving surface: an in-place card and a lifted copy both carry data-slamming.
      const moving = document.querySelector<HTMLElement>("[data-slamming]");

      const box = moving?.getBoundingClientRect();
      arrows.push({ swings: Boolean(box?.width), arrow: strongest() });
      if (box?.width) {
        const parts = [box, ...Array.from(moving!.querySelectorAll("svg"), (part) => part.getBoundingClientRect()).filter((part) => part.width > 0)];
        path.push({
          t: performance.now(),
          x: box.x + box.width / 2, y: box.y + box.height / 2,
          // With the arrow on its leading edge.
          left: Math.min(...parts.map((part) => part.left)), top: Math.min(...parts.map((part) => part.top)),
          right: Math.max(...parts.map((part) => part.right)), bottom: Math.max(...parts.map((part) => part.bottom)),
          out: Math.max(0, -box.left / box.width, -box.top / box.height, (box.right - innerWidth) / box.width, (box.bottom - innerHeight) / box.height),
        });
      }
      if (performance.now() - started < 15_000) requestAnimationFrame(look);
    };
    requestAnimationFrame(look);
  }, FADE_ROOM_MS);
  // The recorder has seen the board at rest before anything is pressed: a slow host may be late with its first frame.
  await page.waitForFunction(() => (window as unknown as { arrowsSeen: unknown[] }).arrowsSeen.length > 0);
}

/** Where the swing lands (its farthest point from home), the frames on the way there, and the most of the card that was off the window on the way there. */
function readSwing(path: Frame[]) {
  const home = path[0];
  const far = (frame: Frame) => Math.hypot(frame.x - home.x, frame.y - home.y);
  const contact = path.reduce((best, frame) => (far(frame) > far(best) ? frame : best));
  const way = path.slice(0, path.indexOf(contact) + 1);
  return { home, contact, way, frames: way.length, out: Math.max(...way.map((frame) => frame.out)) };
}

const arrowsSeen = (page: Page) => page.evaluate(() => (window as unknown as { arrowsSeen: ArrowFrame[] }).arrowsSeen);

/** The plate the attack arrow stops at, and the life total inside it. Clipped like the arrow's live anchors. */
const arrowTarget = (page: Page, seat: number) => page.evaluate((seat) => {
  const clip = (element: Element, box: DOMRect): Box => {
    let [left, top, right, bottom] = [
      Math.max(0, box.left), Math.max(0, box.top), Math.min(innerWidth, box.right), Math.min(innerHeight, box.bottom),
    ];
    for (let node = element.parentElement; node && node !== document.body; node = node.parentElement) {
      const css = getComputedStyle(node);
      const frame = node.getBoundingClientRect();
      if (css.overflowX === "auto" || css.overflowX === "scroll") {
        left = Math.max(left, frame.left);
        right = Math.min(right, frame.right);
      }
      if (css.overflowY === "auto" || css.overflowY === "scroll") {
        top = Math.max(top, frame.top);
        bottom = Math.min(bottom, frame.bottom);
      }
    }
    return { left, top, right, bottom };
  };
  const selectors = [
    `div[data-player-hud="${seat}"]`,
    `button[data-player-hud="${seat}"]`,
    `[data-player-hud="${seat}"]`,
  ];
  for (const selector of selectors) {
    for (const plate of Array.from(document.querySelectorAll<HTMLElement>(selector))) {
      const raw = plate.getBoundingClientRect();
      if (raw.width <= 0 || raw.height <= 0 || raw.right <= 0 || raw.bottom <= 0 || raw.left >= innerWidth || raw.top >= innerHeight) continue;
      const plateBox = clip(plate, raw);
      if (plateBox.right <= plateBox.left || plateBox.bottom <= plateBox.top) continue;
      const life = plate.querySelector<HTMLElement>(`[data-life-total="${seat}"]`);
      const lifeRaw = life?.getBoundingClientRect();
      const lifeBox = life && lifeRaw && lifeRaw.width > 0 && lifeRaw.height > 0 ? clip(life, lifeRaw) : null;
      return { plate: plateBox, life: lifeBox };
    }
  }
  return null;
}, seat);

/** The parts of seat `seat`'s life totals that show: clipped by the window and by every box that scrolls or clips them. */
const shownLife = (page: Page, seat: number) => page.evaluate((seat) => {
  const plates = Array.from(document.querySelectorAll<HTMLElement>(`[data-player-hud="${seat}"]`));
  const totals = plates.flatMap((plate) => plate.querySelector<HTMLElement>("[data-life-pop-host], span.tabular-nums") ?? []);
  return totals.map((total): Box => {
    const r = total.getBoundingClientRect();
    let [left, top, right, bottom] = [Math.max(0, r.left), Math.max(0, r.top), Math.min(innerWidth, r.right), Math.min(innerHeight, r.bottom)];
    for (let node = total.parentElement; node && node !== document.body; node = node.parentElement) {
      const css = getComputedStyle(node);
      const f = node.getBoundingClientRect();
      if (css.overflowX !== "visible") { left = Math.max(left, f.left); right = Math.min(right, f.right); }
      if (css.overflowY !== "visible") { top = Math.max(top, f.top); bottom = Math.min(bottom, f.bottom); }
    }
    return { left, top, right, bottom };
  }).filter((r) => r.right - r.left > 1 && r.bottom - r.top > 1);
}, seat);

/** The gap between a box and the nearest of `boxes`; negative by how deep it covers one. */
const gap = (a: Box, boxes: Box[]) => Math.min(...boxes.map((b) => {
  const x = Math.max(b.left - a.right, a.left - b.right);
  const y = Math.max(b.top - a.bottom, a.top - b.bottom);
  return x > 0 && y > 0 ? Math.hypot(x, y) : Math.max(x, y);
}));

/** The tip of every attack arrow's head. */
const arrowTips = (page: Page) => page.evaluate(() => Array.from(
  document.querySelectorAll<SVGPathElement>("[data-arrow-key*='->'] [data-arrow-head]"),
  (head) => {
    const { e, f } = head.getScreenCTM()!;
    return { x: e, y: f };
  },
));

/** Move the opponent's life total by a few pixels inside its own HUD plate. */
const moveLifeInsidePlate = (page: Page, seat: number) => page.evaluate((seat) => {
  const clip = (element: Element, box: DOMRect) => {
    let [left, top, right, bottom] = [
      Math.max(0, box.left), Math.max(0, box.top), Math.min(innerWidth, box.right), Math.min(innerHeight, box.bottom),
    ];
    for (let node = element.parentElement; node && node !== document.body; node = node.parentElement) {
      const css = getComputedStyle(node);
      const frame = node.getBoundingClientRect();
      if (css.overflowX === "auto" || css.overflowX === "scroll") {
        left = Math.max(left, frame.left);
        right = Math.min(right, frame.right);
      }
      if (css.overflowY === "auto" || css.overflowY === "scroll") {
        top = Math.max(top, frame.top);
        bottom = Math.min(bottom, frame.bottom);
      }
    }
    return { left, top, right, bottom };
  };
  const selectors = [`div[data-player-hud="${seat}"]`, `button[data-player-hud="${seat}"]`, `[data-player-hud="${seat}"]`];
  for (const selector of selectors) {
    for (const plate of Array.from(document.querySelectorAll<HTMLElement>(selector))) {
      const raw = plate.getBoundingClientRect();
      if (raw.width <= 0 || raw.height <= 0 || raw.right <= 0 || raw.bottom <= 0 || raw.left >= innerWidth || raw.top >= innerHeight) continue;
      const plateBox = clip(plate, raw);
      if (plateBox.right <= plateBox.left || plateBox.bottom <= plateBox.top) continue;
      const life = plate.querySelector<HTMLElement>(`[data-life-total="${seat}"]`);
      const lifeRaw = life?.getBoundingClientRect();
      if (!life || !lifeRaw || lifeRaw.width <= 0 || lifeRaw.height <= 0) continue;
      const lifeBox = clip(life, lifeRaw);
      const roomLeft = lifeBox.left - plateBox.left - 4;
      const roomRight = plateBox.right - lifeBox.right - 4;
      const dx = roomRight >= roomLeft ? Math.min(24, roomRight) : -Math.min(24, roomLeft);
      if (Math.abs(dx) >= 4) {
        life.style.translate = `${dx}px 0px`;
        return { x: dx, y: 0 };
      }
      const roomTop = lifeBox.top - plateBox.top - 4;
      const roomBottom = plateBox.bottom - lifeBox.bottom - 4;
      const dy = roomBottom >= roomTop ? Math.min(16, roomBottom) : -Math.min(16, roomTop);
      if (Math.abs(dy) >= 4) {
        life.style.translate = `0px ${dy}px`;
        return { x: 0, y: dy };
      }
    }
  }
  return { x: 0, y: 0 };
}, seat);

const cases = [
  { seats: 2, layout: "focused", width: 1024, height: 768, log: "closed" },
  { seats: 4, layout: "focused", width: 1366, height: 1024, log: "closed" },
  { seats: 4, layout: "split", width: 1024, height: 768, log: "open" },
  { seats: 4, layout: "split", width: 1920, height: 1080, log: "closed" },
  // Not every seat shows in the split band at once here.
  { seats: 6, layout: "split", width: 1024, height: 768, log: "closed" },
  { seats: 4, layout: "split", width: 812, height: 375, log: "closed" },
  // The life total is somewhere else on the screen: the attack follows it.
  { seats: 4, layout: "split", width: 1024, height: 768, log: "closed", moved: true },
] as const;

for (const { seats, layout, width, height, log, ...rest } of cases) {
  const moved = "moved" in rest;
  const pairs = moved ? [[1, 0]] : [[0, seats - 1], [1, 0]];
  for (const [attacking, defending] of pairs) {
    test(`${width}x${height} ${seats} seats ${layout}, log ${log}${moved ? ", life total moved" : ""}: seat ${attacking}'s swing lands on seat ${defending}'s life and its arrow stops at the HUD`, async ({ page }) => {
      const plateGap = PLATE_GAP * Math.max(1, width / 1920);
      await page.setViewportSize({ width, height });
      await load(page, layout, log, board(seats, 8, attacking, defending));
      if (layout === "focused" && seats > 2 && attacking > 0) {
        await page.locator(`button[data-player-hud="${attacking}"]`).first().click();
      }
      await expect(page.locator(`[data-permanent-card="${attackerOf(attacking)}"], [data-grouped-ids~="${attackerOf(attacking)}"]`).first()).toBeAttached();
      await page.waitForTimeout(2500);
      if (moved) {
        await page.locator(`[data-player-hud="${defending}"]`).first().evaluate((plate) => { (plate as HTMLElement).style.translate = "110px -150px"; });
        await page.waitForTimeout(500);
      }
      const life = await shownLife(page, defending);
      expect(life.length, "the attacked player's life total shows").toBeGreaterThan(0);
      const target = await arrowTarget(page, defending);
      const tips = await arrowTips(page);
      // Before the swing: the arrows make way for it, and are gone once all damage is dealt.
      if (seats > 2 && defending !== 0) {
        // An arrow aimed at the middle of the plate would not move when the
        // life total moves inside that same plate.
        const restTips = await arrowTips(page);
        expect(restTips, "the opponent's attack arrow is drawn before the life total moves").toHaveLength(tips.length);
        const shift = await moveLifeInsidePlate(page, defending);
        expect(shift.x !== 0 || shift.y !== 0, "premise: the opponent's life total moves inside its plate").toBe(true);
        await expect.poll(async () => {
          const moved = await arrowTips(page);
          return moved.length === restTips.length && moved.every((tip, index) =>
            Math.abs(tip.x - restTips[index].x) > 0.5 || Math.abs(tip.y - restTips[index].y) > 0.5);
        }, { timeout: 5_000 }).toBe(true);
        await page.waitForTimeout(300);
        const movedTips = await arrowTips(page);
        const movedTarget = await arrowTarget(page, defending);
        expect(movedTarget?.life, "the moved life total still shows").not.toBeNull();
        for (const [index, tip] of movedTips.entries()) {
          const before = restTips[index] ?? restTips[0];
          const moved = { x: tip.x - before.x, y: tip.y - before.y };
          expect.soft(moved.x * shift.x + moved.y * shift.y, "the arrow tip follows the moved life total").toBeGreaterThan(0);
          const point = { left: tip.x, right: tip.x, top: tip.y, bottom: tip.y };
          expect.soft(gap(point, [movedTarget!.life!]), "px from the moved opponent arrow's tip to the life number").toBeGreaterThan(0);
          const edge = gap(point, [movedTarget!.plate]);
          expect.soft(edge, "px from the moved opponent arrow's tip to the plate edge").toBeGreaterThan(0);
          expect.soft(edge, "px from the moved opponent arrow's tip to the plate edge").toBeLessThanOrEqual(plateGap + 2);
        }
        await page.locator(`[data-life-total="${defending}"]`).evaluateAll((all) => {
          for (const life of all) (life as HTMLElement).style.translate = "";
        });
        await expect.poll(() => shownLife(page, defending)).toEqual(life);
      }
      const resting = await page.evaluate((id) => {
        // As permanentSurface resolves it: the card's own laid-out surface, else its group's representative.
        const card = [
          ...Array.from(document.querySelectorAll<HTMLElement>(`[data-permanent-card="${id}"]`)),
          ...Array.from(document.querySelectorAll<HTMLElement>(`[data-permanent-card][data-grouped-ids~="${id}"]`)),
        ].find((element) => element.offsetWidth > 0);
        if (!card) return null;
        const box = card.getBoundingClientRect();
        return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
      }, attackerOf(attacking));
      expect(resting, "the attacker's resting card is laid out").not.toBeNull();
      await followSwing(page);
      await page.keyboard.press("Space");
      await expect.poll(() => page.evaluate(() => (window as unknown as { swing: Frame[] }).swing.length), { timeout: 12_000 }).toBeGreaterThan(0);
      await page.waitForTimeout(2600);
      const swing = readSwing(await page.evaluate(() => (window as unknown as { swing: Frame[] }).swing));
      const landed = gap(swing.contact, life);
      const started = await page.evaluate(() => (window as unknown as { swingStarted: number }).swingStarted);
      // By time and path, not by the number of frames, which a busy host makes few: the card leaves from the
      // attacker, is seen somewhere on the way, and is not against the target before its flight is over.
      const from = (frame: Frame, point: { x: number; y: number }) => Math.hypot(frame.x - point.x, frame.y - point.y);
      const travel = from(swing.contact, resting!);
      expect(from(swing.home, resting!), "px from the first swing frame to the attacker's resting card").toBeLessThanOrEqual(0.3 * travel);
      expect(swing.way.some((frame) => from(frame, resting!) > MOVED_PX && from(frame, swing.contact) > MOVED_PX),
        "a frame between the resting card and contact").toBe(true);
      const arrived = swing.way.find((frame) => from(frame, swing.contact) <= MOVED_PX)!;
      expect(arrived.t - started, "ms from the start of the swing to contact").toBeGreaterThanOrEqual(0.9 * SWING_FLIGHT_MS);
      // The raised card is an eighth larger than the one at rest, which may itself stand against the edge.
      expect.soft(swing.out, "share of the card off the window").toBeLessThanOrEqual(0.12);
      // Against the life total, without covering the number as it changes.
      expect.soft(landed, "px between the card and the attacked player's life total").toBeGreaterThanOrEqual(-2);
      expect.soft(landed, "px between the card and the attacked player's life total").toBeLessThanOrEqual(24);
      // One-on-one games draw no player arrow; a multiplayer table does.
      if (seats === 2) {
        expect(tips, "a 2-seat game draws no player attack arrow").toHaveLength(0);
      } else {
        expect(tips.length, "a multiplayer player attack draws an arrow").toBeGreaterThan(0);
        const seen = await arrowsSeen(page);
        expect(seen[0].arrow, "the arrow shows until the damage").toBe(1);
        // It fades as the card strikes, is gone before the card is back, and doesn't return after the last damage.
        const swinging = seen.flatMap((frame, index) => (frame.swings ? [index] : []));
        const struck = seen.slice(swinging[swing.frames - 1]);
        expect(struck.filter((frame, index) => index > 0 && frame.arrow > struck[index - 1].arrow), "frames in which the arrow comes back").toEqual([]);
        expect(seen.slice(swinging[swinging.length - 1]).filter(({ arrow }) => arrow > 0), "frames with an arrow after the swing").toEqual([]);
        expect(target, "the attacked seat's HUD plate shows").not.toBeNull();
        const plate = target!.plate;
        const lifeBox = target!.life;
        expect(lifeBox, "the attacked seat's life total shows").not.toBeNull();
        const lifeCenterX = (lifeBox!.left + lifeBox!.right) / 2;
        for (const tip of tips) {
          const point = { left: tip.x, right: tip.x, top: tip.y, bottom: tip.y };
          if (defending === 0) {
            // The viewer's bar: the visible tip is at the life total's x and one
            // scaled gap above the bar's top edge, never on a control inside it.
            expect.soft(Math.abs(tip.x - lifeCenterX), "px from the viewer arrow's tip to the life total's x").toBeLessThanOrEqual(2);
            expect.soft(Math.abs(tip.y - (plate.top - plateGap)), "px from the viewer arrow's tip to the bar's top edge").toBeLessThanOrEqual(2);
          } else {
            // An opponent's plate: the visible tip is outside the life number and
            // just outside the plate, level with the life total.
            expect.soft(gap(point, [lifeBox!]), "px from the opponent arrow's tip to the life number").toBeGreaterThan(0);
            const edge = gap(point, [plate]);
            expect.soft(edge, "px from the opponent arrow's tip to the plate edge").toBeGreaterThan(0);
            expect.soft(edge, "px from the opponent arrow's tip to the plate edge").toBeLessThanOrEqual(plateGap + 2);
          }
        }
      }
    });
  }
}

// Red proof: noteStrike in ArrowStage.ts, which hides the arrows while damage shows.
test("an attack arrow makes way for both hits of a double striker and shows while the game waits between them", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await load(page, "split", "closed", board(4, 8, 0, 3, "fencing ace"));
  const arrow = page.locator("[data-arrow-key*='->']");
  const life = page.locator('[data-life-total="3"]').first();
  await expect(arrow).toHaveCSS("opacity", "1");
  await page.waitForTimeout(2500);
  /** How often a card has swung, whether an arrow showed as the last one came back, and whether one shows now. */
  const story = async () => {
    const seen = await arrowsSeen(page);
    const ends = await page.evaluate(() => (window as unknown as { swingEnds: boolean[] }).swingEnds);
    return { swings: ends.length, arrowAsTheyEnd: [...ends], arrowNow: seen[seen.length - 1]?.arrow };
  };
  // Says in the run's output which of the two limits judged each swing, so that a host that always gets the loose
  // one is noticed.
  page.on("console", (message) => {
    if (!message.text().startsWith("arrow limit")) return;
    test.info().annotations.push({ type: "arrow limit", description: message.text() });
    console.log(message.text());
  });
  await followSwing(page);
  await page.keyboard.press("Space");
  // First-strike damage, then every player gets priority: the attack goes on, and so does its arrow.
  await expect.poll(story).toEqual({ swings: 1, arrowAsTheyEnd: [false], arrowNow: 1 });
  expect((await arrowsSeen(page)).some(({ arrow }) => arrow < 0.01), "the arrow is gone altogether while the damage shows").toBe(true);
  await expect(life).toHaveText("19");
  await page.keyboard.press("Space");
  await expect(life).toHaveText("18");
  await expect.poll(story).toEqual({ swings: 2, arrowAsTheyEnd: [false, false], arrowNow: 0 });
  await page.waitForTimeout(1500);
  expect(await story(), "it stays away once all damage is dealt").toEqual({ swings: 2, arrowAsTheyEnd: [false, false], arrowNow: 0 });
});
