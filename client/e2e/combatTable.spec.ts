// Browser callbacks need DOM types in the Node-side e2e project.
/// <reference lib="dom" />
/// <reference lib="esnext.promise" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";

// Restore through the shipped UI and real WASM adapter, never through a mocked
// derived map or a replacement board. Grizzly Bears' printed characteristics:
// https://api.scryfall.com/cards/named?exact=Grizzly%20Bears
// Counters distinguish real permanents without inventing different card names.
function contract(name: string): Record<string, unknown> {
  return JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8")) as Record<string, unknown>;
}
const envelope = contract("state_update.json") as { data: { state: Record<string, unknown> & { players: Record<string, unknown>[] } } };
const native = envelope.data.state;
const objectDefaults = contract("game_object.json");
const noAbilities = { abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [] };
const database = {
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: { type: "Fixed", value: 2 }, toughness: { type: "Fixed", value: 2 },
    loyalty: null, defense: null, oracle_text: null, ...noAbilities,
  },
  forest: {
    name: "Forest", mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)", ...noAbilities,
  },
};
type Scene = "priority" | "attack" | "block";
// Enough opposing creatures that a four-seat table cannot draw them all at a
// readable size on a laptop or tablet, while a 2560 table still can.
// At 1440x900 the empty-hand fan drops the bottom band, leaving a 4-seat split
// pane ~451px wide and ~275px tall for creatures. The 44px fitted-face floor makes
// a 4:3 face ~59px wide, so 5-6 fit per line; 42 cards need at least 7 wrapped
// lines = 7*44 + 6*12 = 380px (~105px past the lane), so the counted pile is
// forced. At 2560x1440 the scaled panes fit ~824px x ~496px, where 42 faces fit in
// 4-5 lines (~212-268px), so the all-visible assertion still holds.
const CROWD = 42;
const ids = (seat: number, duplicate = false, crowd = 8) =>
  Array.from({ length: (seat === 0 ? 8 : crowd) + Number(duplicate) }, (_, index) => 100 + seat * 100 + index);
function object(id: number, owner: number, key: keyof typeof database, overrides: Record<string, unknown> = {}) {
  const card = database[key];
  const power = card.power?.value ?? null;
  const toughness = card.toughness?.value ?? null;
  return {
    ...objectDefaults, id, card_id: id, owner, controller: owner, zone: "Battlefield",
    name: card.name, base_name: card.name, card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
    power, base_power: power, toughness, base_toughness: toughness,
    color: key === "forest" ? [] : ["Green"], base_color: key === "forest" ? [] : ["Green"],
    keywords: [], base_keywords: [], abilities: [], base_abilities: [],
    trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
    replacement_definitions: [], base_replacement_definitions: [],
    counters: {}, timestamp: 1, entered_battlefield_turn: 0, ...overrides,
  };
}
function board(seats: 2 | 3 | 4, scene: Scene, duplicate: boolean, crowd: number) {
  const objects = Array.from({ length: seats }, (_, seat) => [
    ...ids(seat, duplicate, crowd).map((id, index) => object(id, seat, "grizzly bears", {
      counters: index > 0 && index < (seat === 0 ? 8 : crowd) ? { P1P1: index } : {},
      tapped: scene === "block" && seat === 1,
    })),
    object(180 + seat * 100, seat, "forest"),
    ...Array.from({ length: 20 }, (_, index) => object(1000 + seat * 100 + index, seat, "forest", { zone: "Library" })),
  ]).flat();
  const attackers = scene === "block" ? ids(1, duplicate, crowd) : [];
  return {
    ...native, rng_seed: 1, turn_number: 3, active_player: scene === "block" ? 1 : 0,
    phase: scene === "attack" ? "DeclareAttackers" : scene === "block" ? "DeclareBlockers" : "PreCombatMain",
    players: Array.from({ length: seats }, (_, id) => ({
      ...native.players[0], id, library: Array.from({ length: 20 }, (_, index) => 1000 + id * 100 + index), hand: [], graveyard: [],
    })),
    seat_order: Array.from({ length: seats }, (_, id) => id),
    objects: Object.fromEntries(objects.map((entry) => [entry.id, entry])),
    battlefield: objects.filter((entry) => entry.zone === "Battlefield").map((entry) => entry.id),
    stack: [], exile: [], command_zone: [], next_object_id: 5000,
    combat: scene === "priority" ? null : {
      attackers: attackers.map((object_id) => ({ object_id, defending_player: 0, attack_target: { type: "Player", data: 0 } })),
      blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [],
      pending_blocker_declaration_events: [], damage_assignments: {},
      first_strike_done: false, damage_step_index: null, pending_damage: [], regular_damage_done: false,
    },
    priority_player: 0, priority_passes: [],
    waiting_for: scene === "attack" ? {
      type: "DeclareAttackers", data: {
        player: 0, valid_attacker_ids: ids(0, duplicate),
        valid_attack_targets: Array.from({ length: seats - 1 }, (_, index) => ({ type: "Player", data: index + 1 })),
      },
    } : scene === "block" ? {
      type: "DeclareBlockers", data: {
        player: 0, valid_blocker_ids: ids(0, duplicate),
        valid_block_targets: Object.fromEntries(ids(0, duplicate).map((id) => [id, attackers])),
      },
    } : { type: "Priority", data: { player: 0 } },
    priority_passing_modes: Object.fromEntries(Array.from({ length: seats }, (_, id) => [id, "FullControl"])),
  };
}
interface CombatTableFixture {
  objects: Record<string, Record<string, unknown>>;
  turn_number: number;
  combat: {
    attackers: { object_id: number; defending_player: number; attack_target: { type: string; data: number } }[];
  } | null;
}

/** A card with an image of 488x680 px, and where that image prints its names: left, top, right, bottom. */
interface PrintedImage {
  layout: string;
  orientation: "portrait" | "landscape";
  /** Both names of a card with two. */
  faces?: string[];
  names: [number, number, number, number][];
}

const oracleId = (images: Record<string, PrintedImage>, name: string) =>
  `00000000-0000-4000-8000-${String(Object.keys(images).indexOf(name)).padStart(12, "0")}`;

type LoadMotion = { reducedMotion: boolean; animationSpeed: number };
const MOTION_OFF: LoadMotion = { reducedMotion: true, animationSpeed: 0 };
const MOTION_ON: LoadMotion = { reducedMotion: false, animationSpeed: 1 };
async function load(page: Page, seats: 2 | 3 | 4, scene: Scene = "priority", duplicate = false, display: "art_crop" | "full_card" = "art_crop", motion: boolean | Partial<LoadMotion> = false, crowd = 8, prepare?: (state: CombatTableFixture) => void, { preferences = {}, images = {} }: { preferences?: Record<string, unknown>; images?: Record<string, PrintedImage> } = {}) {
  const settings: LoadMotion = typeof motion === "boolean"
    ? (motion ? MOTION_ON : MOTION_OFF)
    : { ...MOTION_OFF, ...motion };
  await page.emulateMedia({ reducedMotion: settings.reducedMotion ? "reduce" : "no-preference" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: Object.fromEntries(Object.entries(images).map(([name, { layout, orientation, faces = [name] }], index) => [oracleId(images, name), {
    oracle_id: oracleId(images, name), name: faces.join(" // "), layout, face_names: faces.map((face) => face.toLowerCase()),
    mana_cost: "", cmc: 0, type_line: "", colors: [], color_identity: [], keywords: [],
    faces: [{ normal: `https://cards.scryfall.io/normal/front/0/0/${index}.jpg`, orientation }],
  }])) }));
  await page.route("https://cards.scryfall.io/**", (route) => {
    const names = Object.values(images)[Number(/(\d+)\.jpg/.exec(route.request().url())![1])].names;
    const bars = names.map(([x0, y0, x1, y1]) => `<rect x="${x0}" y="${y0}" width="${x1 - x0}" height="${y1 - y0}" fill="#fff"/>`).join("");
    return route.fulfill({ contentType: "image/svg+xml", body: `<svg xmlns="http://www.w3.org/2000/svg" width="488" height="680"><rect width="488" height="680" fill="#345"/>${bars}</svg>` });
  });
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript(({ display, animationSpeed, preferences }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: {
      language: "en", cardSize: "medium", multiplayerBoardLayout: "split", multiplayerSplitLayoutNudgeDismissed: true,
      battlefieldCardDisplay: display, tapRotation: "mtga", animationSpeedMultiplier: animationSpeed,
      masterVolume: 0, sfxVolume: 0, musicVolume: 0, cardPreviewMode: "side", boardBackground: "none",
      nativeEngineEnabled: false, priorityPassingMode: "FullControl", logPanelLastChoice: "closed",
      dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true, telemetryEnabled: false,
      ...preferences,
    } }));
  }, { display, animationSpeed: settings.animationSpeed, preferences });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  const state = board(seats, scene, duplicate, crowd);
  prepare?.(state);
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await settle(page);
}
async function settle(page: Page) {
  // Consecutive rendered rectangles, not an assumed animation duration. A seat
  // re-fits its zoom once its cards stop gliding (900ms after a change), so a
  // rest shorter than that can be the seat still waiting to take its size back.
  let previous = "";
  let stable = 0;
  await expect.poll(async () => {
    const current = await page.locator("[data-permanent-card]").evaluateAll((cards) => JSON.stringify(cards.map((card) => {
      const r = card.getBoundingClientRect();
      return [r.x, r.y, r.width, r.height].map((value) => Math.round(value * 10));
    })));
    stable = current === previous ? stable + 1 : 0;
    previous = current;
    return stable;
  }, { intervals: [100], timeout: 30_000 }).toBeGreaterThanOrEqual(12);
}
const card = (page: Page, id: number) => page.locator(`[data-permanent-card="${id}"]`);
const pile = (page: Page, seat = 1) => page.getByTestId(`player-area-${seat}`).getByRole("button", { name: /^Open creatures drawer/ });
const drawer = (page: Page) => page.getByRole("dialog", { name: /^Creatures \(/ });
async function box(target: Locator) {
  await expect(target).toBeVisible();
  const bounds = await target.boundingBox();
  expect(bounds).not.toBeNull();
  return bounds!;
}
async function point(page: Page, target: Locator, touch = false) {
  const r = await box(target);
  const x = r.x + r.width / 2;
  const y = r.y + r.height / 2;
  expect(await target.evaluate((element, p) => element.contains(document.elementFromPoint(p.x, p.y)), { x, y })).toBe(true);
  if (touch) await page.touchscreen.tap(x, y);
  else await page.mouse.click(x, y);
}
/** Waits until a corner button shows its own words: no crossfade on it or its labels is still in the half that hides
 *  them, and no picture of an old button is still fading out over the panel. */
async function settledCornerButton(page: Page, target: Locator) {
  await expect(target).toBeVisible();
  await page.waitForFunction((element) => {
    const fading = (el: Element) => (el.getAnimations?.() ?? []).some((animation) => animation.playState === "running"
      && (animation.effect as KeyframeEffect | null)?.getKeyframes?.().some((frame) => "opacity" in frame));
    const button = element as HTMLElement;
    if ([button, ...Array.from(button.querySelectorAll("[data-corner-label]"))].some(fading)) return false;
    return Array.from(document.querySelectorAll(".corner-action-fading > *"))
      .every((picture) => Number(getComputedStyle(picture).opacity) === 0);
  }, await target.elementHandle(), { timeout: 10_000 });
}
// Tailwind publishes its palette in oklch, so compare against the token as the
// browser computes it, never an rgb literal.
async function outlined(target: Locator, token: "orange-400" | "sky-400") {
  const color = await target.evaluate((element, token) => {
    const probe = element.appendChild(document.createElement("span"));
    probe.style.color = `var(--color-${token})`;
    const computed = getComputedStyle(probe).color;
    probe.remove();
    return computed;
  }, token);
  await expect.poll(() => target.evaluate((element, color) => Array.from(element.querySelectorAll("*"), (child) => {
    const css = getComputedStyle(child);
    const r = child.getBoundingClientRect();
    return css.outlineStyle === "dashed" && parseFloat(css.outlineWidth) >= 2 && css.outlineColor === color && r.width > 0 && r.height > 0;
  }).some(Boolean), color)).toBe(true);
}
const arrowTone = { attack: "[data-arrow-key*='->']", block: "[data-arrow-key*=':']" };
/** Where an arrow starts and where the tip of its head is, on screen. */
const arrowEnds = (arrow: Locator) => arrow.evaluate((element) => {
  const line = element.querySelector<SVGPathElement>("[data-arrow-line]")!;
  const from = line.getPointAtLength(0).matrixTransform(line.getScreenCTM()!);
  const head = element.querySelector<SVGPathElement>("[data-arrow-head]")!.getScreenCTM()!;
  return { from: { x: from.x, y: from.y }, tip: { x: head.e, y: head.f }, length: line.getTotalLength() };
});
const outsideBy = (p: { x: number; y: number }, r: { x: number; y: number; width: number; height: number }) =>
  Math.hypot(Math.max(r.x - p.x, 0, p.x - r.x - r.width), Math.max(r.y - p.y, 0, p.y - r.y - r.height));
/** Room between an arrow's tip and the plate it points at, 4px at scale 1, and a pixel of rounding. */
const PLATE_REACH = 6;
async function expectArc(page: Page, tone: "attack" | "block", source: Locator, destination: Locator) {
  const arrow = page.locator(arrowTone[tone]).last();
  await expect(arrow).toBeVisible();
  // The head travels out from its source, so read it until it has arrived.
  await expect.poll(async () => {
    const { from, tip, length } = await arrowEnds(arrow);
    const gaps = [outsideBy(from, await box(source)), outsideBy(tip, await box(destination))];
    return length > 20 && gaps[0] === 0 && gaps[1] <= PLATE_REACH ? "anchored" : JSON.stringify({ from, tip, length, gaps });
  }, { timeout: 15_000 }).toBe("anchored");
}

// Red proof: PermanentCard.tsx's canAttackNow -> ATTACK_MARK branch, its
// isAttacking -> AttackArrow render, or attackRelations in arrowRelations.ts.
test("declaring attackers outlines eligible cards and draws chosen attack arrows", { tag: "@smoke" }, async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await load(page, 4, "attack");
  for (const id of ids(0)) await outlined(card(page, id), "orange-400");
  await expect(page.locator(arrowTone.attack)).toHaveCount(0);
  await point(page, card(page, 100));
  const chevron = card(page, 100).locator("svg").first();
  await expect(chevron).toBeVisible();
  const chevronBox = await box(chevron);
  const chosenBox = await box(card(page, 100));
  expect(chevronBox.y).toBeLessThan(chosenBox.y);
  expect(chevronBox.width).toBeGreaterThan(chosenBox.width / 2);
  await point(page, page.getByRole("button", { name: "Confirm Attackers (1)", exact: true }));
  await point(page, page.getByRole("button", { name: /^Attack .* with 1 creature$/ }).first());
  await settle(page);
  await expectArc(page, "attack", card(page, 100), page.locator('div[data-player-hud="1"]').first());
  const plate = await box(page.locator('div[data-player-hud="1"]').first());
  const life = await box(page.locator('div[data-player-hud="1"] [data-life-total="1"]').first());
  const { tip: arrowTip } = await arrowEnds(page.locator(arrowTone.attack).last());
  const edgeGap = outsideBy(arrowTip, plate);
  expect(edgeGap, "the opponent-plate arrow stops at the plate's edge").toBeGreaterThan(0);
  expect(edgeGap, "the opponent-plate arrow stops at the plate's edge").toBeLessThanOrEqual(PLATE_REACH);
  expect(
    arrowTip.x > life.x && arrowTip.x < life.x + life.width
      && arrowTip.y > life.y && arrowTip.y < life.y + life.height,
    "the opponent-plate arrow never lands under the life number",
  ).toBe(false);
  const transform = await card(page, 100).evaluate((element) => new DOMMatrixReadOnly(getComputedStyle(element).transform).b);
  expect(Math.abs(transform)).toBeGreaterThan(0.01); // Real declaration tapped the Bears.
});

// Red proof: useArrowFocusTarget.ts answering at once, or for a card without arrows.
test("the mouse crossing nine cards fades no attack arrow; resting on an attacker steps the other one back", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await page.clock.install();
  await load(page, 4, "attack", false, "art_crop", true);
  await point(page, card(page, 100));
  await point(page, card(page, 101));
  const confirm = page.getByRole("button", { name: "Confirm Attackers (2)", exact: true });
  await settledCornerButton(page, confirm);
  await point(page, confirm);
  await point(page, page.getByRole("button", { name: "Distribute", exact: true }));
  await point(page, page.getByRole("button", { name: "Even Split All", exact: true }));
  await point(page, page.getByRole("button", { name: "Declare 2 Attackers", exact: true }));
  const arrow = (id: number) => page.locator(`[data-arrow-key^="${id}->"]`);
  await expect(arrow(100)).toHaveCount(1);
  await expect(arrow(101)).toHaveCount(1);
  await settle(page);
  const strength = (id: number) => arrow(id).evaluate((element) => Number(getComputedStyle(element).opacity));

  // Seven of the viewer's cards that carry no arrow, then both attackers.
  const row = [...ids(0).slice(2), 180, 101, 100];
  const stops = await Promise.all(row.map(async (id) => {
    const r = await box(card(page, id));
    return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
  }));
  expect(stops).toHaveLength(9);
  // The page's clock stands still between the steps, so a slow machine can't turn a
  // passing mouse into a resting one.
  await page.mouse.move(5, 540);
  await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 1_000);
  const crossed: number[][] = [];
  for (const [index, stop] of stops.entries()) {
    await page.mouse.move(stop.x, stop.y);
    const over = await page.evaluate(({ x, y }) => document.elementFromPoint(x, y)?.closest("[data-object-id]")?.getAttribute("data-object-id"), stop);
    expect(Number(over), "the mouse is on the card").toBe(row[index]);
    await page.clock.runFor(50);
    // The browser's own fade doesn't follow that clock.
    await page.waitForTimeout(200);
    crossed.push([await strength(100), await strength(101)]);
  }
  await page.mouse.move(5, 540);
  await page.clock.runFor(600);
  await page.clock.resume();
  expect(crossed).toEqual(row.map(() => [1, 1]));

  // A card without arrows says nothing about the others, however long the mouse stays.
  await page.mouse.move(stops[0].x, stops[0].y);
  await page.waitForTimeout(600);
  expect([await strength(100), await strength(101)]).toEqual([1, 1]);

  await page.mouse.move(stops[8].x, stops[8].y);
  await expect.poll(() => strength(101)).toBe(0.3);
  expect(await strength(100)).toBe(1);
  await page.mouse.move(5, 540);
  await expect.poll(() => strength(101)).toBe(1);
});

interface ArrowLife {
  /** Frames it was on the page, and frames it was missing between them. */
  frames: number;
  missing: number;
  /** Elements that have been this arrow. */
  drawnAs: number;
  /** Farthest the start was from its own card, and the tip from its target once it had arrived, in px. */
  startOff: number;
  tipOff: number;
  arrived: boolean;
  /** Weakest it has been since it first stood at full strength. */
  weakest: number | null;
  /** Strength in the last frame, and the most it ever fell from one frame to the next. */
  last: number;
  fell: number;
}
/** Follows every arrow after every frame, from before it exists. */
async function followArrows(page: Page) {
  await page.evaluate((reach) => {
    const lives: Record<string, ArrowLife> = {};
    const elements = new Map<string, Set<Element>>();
    (window as unknown as { __arrows: typeof lives }).__arrows = lives;
    /** Pixels from a point to an element's own, possibly turned, box. */
    const outside = (x: number, y: number, element: HTMLElement) => {
      const bounds = element.getBoundingClientRect();
      const turn = new DOMMatrixReadOnly(getComputedStyle(element).transform);
      const angle = Math.atan2(turn.b, turn.a);
      const cos = Math.cos(angle);
      const sin = Math.sin(angle);
      // The zoom a seat fits its cards with: the turned layout box against the drawn bounds.
      const zoom = bounds.width / (element.offsetWidth * Math.abs(cos) + element.offsetHeight * Math.abs(sin));
      const dx = x - bounds.left - bounds.width / 2;
      const dy = y - bounds.top - bounds.height / 2;
      return Math.hypot(
        Math.max(0, Math.abs(dx * cos + dy * sin) - element.offsetWidth * zoom / 2),
        Math.max(0, Math.abs(dy * cos - dx * sin) - element.offsetHeight * zoom / 2),
      );
    };
    const visible = (selector: string) => Array.from(document.querySelectorAll<HTMLElement>(selector))
      .find((element) => element.getBoundingClientRect().width > 0 && !element.closest("[data-seat-hold], [data-seat-held]"));
    // A seat that finds its size is laid out unseen under a still picture of itself. The picture keeps no ids: they are
    // noted when it is taken, while both are alike.
    const pictures = new Map<Element, Map<string, HTMLElement>>();
    new MutationObserver((records) => {
      for (const picture of records.flatMap(({ addedNodes }) => Array.from(addedNodes))) {
        if (!(picture instanceof HTMLElement) || !picture.matches("[data-seat-hold]")) continue;
        const [copies, lives] = [picture.firstElementChild, picture.parentElement?.querySelector(":scope > [data-seat-held]")]
          .map((root) => Array.from(root?.querySelectorAll<HTMLElement>("*") ?? []));
        const surfaces = new Map<string, HTMLElement>();
        lives.forEach((live, i) => {
          const plate = live.dataset.playerHud && `p${live.dataset.playerHud}`;
          for (const id of [live.dataset.permanentCard, ...(live.dataset.groupedIds?.split(" ") ?? []), plate]) {
            if (id && !surfaces.has(id)) surfaces.set(id, copies[i]);
          }
        });
        pictures.set(picture, surfaces);
      }
    }).observe(document.body, { subtree: true, childList: true });
    const pictureOf = (id: string) => {
      for (const [picture, surfaces] of pictures) if (picture.isConnected && surfaces.has(id)) return surfaces.get(id);
    };
    (window as unknown as { __pictureOf: typeof pictureOf }).__pictureOf = pictureOf;
    const cardOf = (id: string) => pictureOf(id) ?? visible(`[data-permanent-card="${id}"]`) ?? visible(`[data-grouped-ids~="${id}"]`);
    const measure = () => {
      const present = new Set<string>();
      for (const arrow of Array.from(document.querySelectorAll<SVGGElement>("[data-arrow-key]"))) {
        const key = arrow.dataset.arrowKey ?? "";
        const line = arrow.querySelector<SVGPathElement>("[data-arrow-line]");
        const head = arrow.querySelector<SVGPathElement>("[data-arrow-head]")?.getScreenCTM();
        const [from, to] = key.split(/->|:/);
        const source = cardOf(from);
        const target = to.startsWith("p") ? pictureOf(to) ?? visible(`[data-player-hud="${to.slice(1)}"]`) : cardOf(to.replace("o", ""));
        if (!line?.getAttribute("d") || !head || !source || !target) continue;
        if ([line, arrow.querySelector("[data-arrow-head]")!].some((part) => getComputedStyle(part).visibility !== "visible")) continue;
        present.add(key);
        const life = lives[key] ??= { frames: 0, missing: 0, drawnAs: 0, startOff: 0, tipOff: 0, arrived: false, weakest: null, last: 0, fell: 0 };
        const drawnAs = elements.get(key) ?? new Set();
        elements.set(key, drawnAs.add(arrow));
        life.drawnAs = drawnAs.size;
        life.frames += 1;
        const start = line.getPointAtLength(0).matrixTransform(line.getScreenCTM()!);
        life.startOff = Math.max(life.startOff, outside(start.x, start.y, source));
        const tipOff = outside(head.e, head.f, target);
        life.arrived ||= tipOff <= reach;
        if (life.arrived) life.tipOff = Math.max(life.tipOff, tipOff);
        const strength = Number(getComputedStyle(arrow).opacity);
        life.fell = Math.max(life.fell, life.last - strength);
        life.last = strength;
        if (life.weakest !== null || strength === 1) life.weakest = Math.min(life.weakest ?? 1, strength);
      }
      for (const [key, life] of Object.entries(lives)) if (!present.has(key)) life.missing += 1;
    };
    // Measured in a task after the frame, when every arrow has been drawn for it.
    const channel = new MessageChannel();
    channel.port1.onmessage = measure;
    const tick = () => { channel.port2.postMessage(0); requestAnimationFrame(tick); };
    requestAnimationFrame(tick);
  }, PLATE_REACH);
}
async function expectSteadyArrows(page: Page, count: number) {
  const lives = await page.evaluate(() => (window as unknown as { __arrows: Record<string, ArrowLife> }).__arrows);
  const report = JSON.stringify(lives);
  expect(Object.keys(lives), report).toHaveLength(count);
  for (const [key, life] of Object.entries(lives)) {
    expect.soft(life.frames, `${key} was followed for a while`).toBeGreaterThan(10);
    expect.soft(life.arrived, `${key} reached its target`).toBe(true);
    // A pixel for the browser's rounding.
    expect.soft(life.startOff, `${key} starts on its own card: ${report}`).toBeLessThanOrEqual(1);
    expect.soft(life.tipOff, `${key} stays on its target: ${report}`).toBeLessThanOrEqual(PLATE_REACH);
    expect.soft([life.missing, life.drawnAs, life.weakest, life.fell], `${key} is born once and never blinks: ${report}`).toEqual([0, 1, 1, 0]);
  }
}

// Red proof: tailPoint in arrowGeometry.ts for the start, rectOf in ArrowStage.ts for following the cards.
test("every attack arrow starts on its own card, reaches its target and never blinks, also while the cards turn", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await load(page, 4, "attack", false, "art_crop", true);
  await followArrows(page);
  await point(page, page.getByRole("button", { name: "Attack with All", exact: true }));
  const confirm = page.getByRole("button", { name: "Confirm Attackers (8)", exact: true });
  await settledCornerButton(page, confirm);
  await point(page, confirm);
  await point(page, page.getByRole("button", { name: "Distribute", exact: true }));
  await point(page, page.getByRole("button", { name: "Even Split All", exact: true }));
  await point(page, page.getByRole("button", { name: "Declare 8 Attackers", exact: true }));
  await expect(page.locator(arrowTone.attack)).toHaveCount(8);
  await settle(page);
  await expectSteadyArrows(page, 8);

  // Embers, glows and the hand's bouncing hint go on, and the arrows sleep through them.
  const looks = await page.evaluate(async () => {
    const real = document.querySelectorAll.bind(document);
    let count = 0;
    document.querySelectorAll = ((selector: string) => {
      if (selector.startsWith("[data-pile-count]")) count += 1;
      return real(selector);
    }) as typeof document.querySelectorAll;
    // A real wait: it shows that nothing happens.
    await new Promise((resolve) => setTimeout(resolve, 1000));
    return count;
  });
  expect(looks, "times the arrows were measured on a board at rest").toBeLessThan(10);
});

// Red proof: ArrowStage.update making a new arrow for a relation it already draws.
for (const seats of [2, 3, 4] as const) {
  test(`${seats} players: block arrows hold still from the first choice through the confirmation`, async ({ page }) => {
    await page.setViewportSize({ width: 1920, height: 1080 });
    await load(page, seats, "block", false, "art_crop", true);
    await followArrows(page);
    for (const [blocker, attacker] of [[100, 200], [101, 200], [102, 203]]) {
      await point(page, card(page, blocker));
      await point(page, card(page, attacker));
      await expect(page.locator(`[data-arrow-key="${blocker}:${attacker}"]`)).toHaveCount(1);
    }
    const confirm = page.getByRole("button", { name: "Confirm Blockers (3)", exact: true });
    await settledCornerButton(page, confirm);
    await point(page, confirm);
    await expect(confirm).toHaveCount(0);
    await settle(page);
    // Eight attacks on this player go without saying in a two-player game.
    await expectSteadyArrows(page, seats === 2 ? 3 : 11);
  });
}

/** The names and power boxes on the table that lines don't turn see-through over, wholly or in part. Each is found by
 *  what it says, and only the part of it that shows has to be kept clear. */
const uncleared = (page: Page) => page.evaluate(() => {
  const cuts = document.querySelectorAll('[data-arrow-overlay] mask path[fill="#2a2a2a"]');
  if (cuts.length !== 1) throw new Error(`${cuts.length} paths cut the names out, not one`);
  const outline = new Path2D(cuts[0].getAttribute("d") ?? "");
  const canvas = document.createElement("canvas").getContext("2d")!;
  const says = (node: Element | null) => node?.textContent?.trim() ?? "";
  const labels = Array.from(document.querySelectorAll("[data-permanent-card]")).flatMap((card) => {
    const parts = Array.from(card.querySelectorAll<HTMLElement>("*"));
    // A name bar comes first on its card. The full cards here have no picture, so their name is a heading on them.
    const name = parts.find((part) => /^(Grizzly Bears|Forest)$/.test(says(part)) && part.childElementCount === 0);
    // The box around the numbers, not a layer inside it.
    const power = parts.find((part) => /^\d+\/\d+$/.test(says(part)));
    return [name, power].flatMap((part) => (part ? [{ label: part, card: card.getAttribute("data-permanent-card") }] : []));
  });
  const all = labels.flatMap(({ label, card }) => {
    let { left, top, right, bottom } = label.getBoundingClientRect();
    for (let node = label.parentElement; node && node !== document.body; node = node.parentElement) {
      if (getComputedStyle(node).overflowY === "visible") continue;
      const frame = node.getBoundingClientRect();
      [left, top, right, bottom] = [Math.max(left, frame.left), Math.max(top, frame.top), Math.min(right, frame.right), Math.min(bottom, frame.bottom)];
    }
    // Half a pixel for rounding.
    [left, top, right, bottom] = [Math.max(left, 0) + 0.5, Math.max(top, 0) + 0.5, Math.min(right, innerWidth) - 0.5, Math.min(bottom, innerHeight) - 0.5];
    if (right <= left || bottom <= top) return [];
    const points = [0, 0.25, 0.5, 0.75, 1].flatMap((u) => [0, 0.5, 1].map((v) => [left + u * (right - left), top + v * (bottom - top)]));
    return [{ card, says: label.textContent, box: [left, top, right, bottom].map(Math.round), clear: points.every(([x, y]) => canvas.isPointInPath(outline, x, y)) }];
  });
  return { count: all.length, uncleared: all.filter(({ clear }) => !clear), mine: all.filter(({ card }) => card === "100") };
});

// Red proof: readLabels in ArrowStage.ts, with shares of the card's own box in place of the real name and power box.
for (const display of ["art_crop", "full_card"] as const) {
  test(`${display}: lines are see-through over the whole name and power box, on narrow cards and on cards scrolled halfway out`, async ({ page }) => {
    await page.setViewportSize({ width: 812, height: 375 });
    await load(page, 4, "block", false, display);
    await expect(page.locator(arrowTone.attack).first()).toBeVisible();
    const mine = await box(card(page, 100));
    expect(mine.width, "premise: a narrow card").toBeLessThan(65);
    const whole = await uncleared(page);
    expect(whole.uncleared).toEqual([]);
    expect(whole.mine.map(({ says }) => says)).toEqual(["Grizzly Bears", "2/2"]);
    const power = whole.mine[1].box;

    // The viewer's row as a crowded one scrolls, until only `rest` px of the first card's power box show at its top.
    const scrollTo = (rest: number) => card(page, 100).evaluate((element, { bottom, rest }) => {
      const row = element.closest<HTMLElement>("[data-battlefield-row]")!;
      row.scrollTop = 0;
      const { height, top } = element.getBoundingClientRect();
      Object.assign(row.style, { overflowY: "auto", height: `${height}px`, maxHeight: `${height}px`, paddingBottom: "300px", boxSizing: "border-box", alignContent: "flex-start" });
      const shift = element.getBoundingClientRect().top - top;
      row.scrollTop = bottom + shift - row.getBoundingClientRect().top - rest;
      return row.scrollTop;
    }, { bottom: power[3], rest });
    // Halfway through the power box, then only what sticks out below the card.
    for (const rest of display === "art_crop" ? [7, 2] : [7]) {
      expect(await scrollTo(rest), "premise: the row scrolls").toBeGreaterThan(5);
      await settle(page);
      const cut = await uncleared(page);
      expect(cut.mine.map(({ says }) => says), `the first card's power box still shows, ${rest}px of it`).toEqual(["2/2"]);
      expect(cut.mine[0].box[3] - cut.mine[0].box[1], "and only in part").toBeLessThan(power[3] - power[1]);
      expect(cut.uncleared).toEqual([]);
    }
  });
}

/** Has `attacker` attack `target` on a board loaded at priority, declared and accepted. */
function declareAttack(state: CombatTableFixture, attacker: number, target: { type: "Player" | "Battle"; data: number }, defender: number) {
  Object.assign(state, {
    active_player: state.objects[attacker].controller, phase: "DeclareAttackers",
    combat: {
      attackers: [{ object_id: attacker, defending_player: defender, attack_target: target }],
      attacked_permanents: target.type === "Battle" ? { [attacker]: { object_id: target.data, incarnation: 0 } } : {},
      blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [],
      pending_blocker_declaration_events: [], damage_assignments: {},
      first_strike_done: false, damage_step_index: null, pending_damage: [], regular_damage_done: false,
    },
  });
  state.objects[attacker].tapped = true;
}

// Red proof: CardImage.tsx marking the strip along the top of every image.
test("full_card: lines are see-through over the whole name of an attacked battle, and over the names of a Room and a flip card", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  // Measured on Scryfall's images of these cards.
  const images: Record<string, PrintedImage> = {
    "Grizzly Bears": { layout: "normal", orientation: "portrait", names: [[44, 40, 200, 68]] },
    "Invasion of Zendikar": { layout: "transform", orientation: "landscape", faces: ["Invasion of Zendikar", "Awakened Skyclave"], names: [[24, 312, 60, 556]] },
    "Bottomless Pool": { layout: "split", orientation: "landscape", faces: ["Bottomless Pool", "Locker Room"], names: [[28, 436, 58, 608], [28, 152, 58, 300]] },
    "Akki Lavarunner": { layout: "flip", orientation: "portrait", faces: ["Akki Lavarunner", "Tok-Tok, Volcano Born"], names: [[44, 46, 244, 74], [168, 584, 448, 612]] },
  };
  const [BEARS, BATTLE, ROOM, FLIP] = [100, 190, 191, 192];
  // As in a real game, a card finds its image by its printing. A Room with both doors locked has no name (CR 709.5).
  const printed = (name: string) => ({ printed_ref: { oracle_id: oracleId(images, name), face_name: name } });
  const permanent = (id: number, name: string, core: string, subtypes: string[], more: Record<string, unknown> = {}) => {
    const types = { supertypes: [], core_types: [core], subtypes };
    return object(id, 0, "forest", { name, base_name: name, card_types: types, base_card_types: types, ...printed(name), ...more });
  };
  await load(page, 2, "priority", false, "full_card", false, 1, (state) => {
    for (let id = 101; id < 108; id++) delete state.objects[id];
    Object.assign(state.objects[BEARS], printed("Grizzly Bears"));
    Object.assign(state.objects, {
      // The other player protects it, so its controller can attack it (CR 310.9b).
      [BATTLE]: permanent(BATTLE, "Invasion of Zendikar", "Battle", ["Siege"], {
        defense: 3, base_defense: 3, counters: { defense: 3 }, chosen_attributes: [{ type: "Player", value: 1 }],
      }),
      [ROOM]: permanent(ROOM, "Bottomless Pool", "Enchantment", ["Room"], { tapped: true }),
      [FLIP]: permanent(FLIP, "Akki Lavarunner", "Creature", ["Goblin", "Warrior"], { power: 1, base_power: 1, toughness: 1, base_toughness: 1 }),
    });
    const table = state as unknown as { battlefield: number[] };
    table.battlefield = [...table.battlefield.filter((id) => id < 101 || id > 107), BATTLE, ROOM, FLIP];
    declareAttack(state, BEARS, { type: "Battle", data: BATTLE }, 1);
  }, { images });
  const line = page.locator(`[data-arrow-key="${BEARS}->o${BATTLE}"]`);
  await expect(line).toHaveCount(1);
  // The battle to the right of the Bears and a little above, so that the line comes in over its left edge.
  await page.evaluate(([bears, battle]) => {
    const [from, to] = [bears, battle].map((id) => document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!);
    const [a, b] = [from, to].map((element) => element.getBoundingClientRect());
    const zoom = b.width / to.offsetWidth;
    to.style.translate = `${(a.right + b.width - b.left) / zoom}px ${(a.top - b.height * 0.3 - b.top) / zoom}px`;
    window.dispatchEvent(new Event("resize"));
  }, [BEARS, BATTLE]);
  await settle(page);
  const names = await page.evaluate((cards) => {
    const cuts = document.querySelectorAll('[data-arrow-overlay] mask path[fill="#2a2a2a"]');
    if (cuts.length !== 1) throw new Error(`${cuts.length} paths cut the names out, not one`);
    const outline = new Path2D(cuts[0].getAttribute("d") ?? "");
    const canvas = document.createElement("canvas").getContext("2d")!;
    const lines = Array.from(document.querySelectorAll<SVGPathElement>("[data-arrow-line]"));
    const drawn = lines.flatMap((path) => Array.from({ length: 401 }, (_, i) => path.getPointAtLength(path.getTotalLength() * i / 400)));
    return cards.flatMap(({ id, names }) => {
      const card = document.querySelector<HTMLElement>(`[data-permanent-card="${id}"]`)!;
      const image = Array.from(card.querySelectorAll("img")).find((img) => img.src.includes("cards.scryfall.io"));
      // The image, not its card: the card reaches a little below it.
      const face = image ?? card;
      const bounds = face.getBoundingClientRect();
      const { a, b } = new DOMMatrixReadOnly(getComputedStyle(card).transform);
      const angle = Math.atan2(b, a);
      const [cos, sin] = [Math.cos(angle), Math.sin(angle)];
      const zoom = bounds.width / (face.offsetWidth * Math.abs(cos) + face.offsetHeight * Math.abs(sin));
      const [width, height] = [face.offsetWidth * zoom, face.offsetHeight * zoom];
      const [x, y] = [bounds.left + bounds.width / 2, bounds.top + bounds.height / 2];
      return names.map(([x0, y0, x1, y1]) => {
        const spots = [0, 0.25, 0.5, 0.75, 1].flatMap((u) => [0, 0.25, 0.5, 0.75, 1].map((v) => {
          const [dx, dy] = [((x0 + u * (x1 - x0)) / 488 - 0.5) * width, ((y0 + v * (y1 - y0)) / 680 - 0.5) * height];
          return [x + dx * cos - dy * sin, y + dx * sin + dy * cos];
        }));
        const crossings = drawn.filter((point) => {
          const [dx, dy] = [(point.x - x) * cos + (point.y - y) * sin, (point.y - y) * cos - (point.x - x) * sin];
          const [px, py] = [(dx / width + 0.5) * 488, (dy / height + 0.5) * 680];
          return px >= x0 && px <= x1 && py >= y0 && py <= y1;
        }).length;
        return { id, loaded: (image?.naturalWidth ?? 0) > 0, turned: Math.abs(sin) > 0.05, crossings, clear: spots.every(([sx, sy]) => canvas.isPointInPath(outline, sx, sy)) };
      });
    });
  }, [[BEARS, "Grizzly Bears"], [BATTLE, "Invasion of Zendikar"], [ROOM, "Bottomless Pool"], [FLIP, "Akki Lavarunner"]].map(([id, name]) => ({ id, names: images[name].names })));
  const report = JSON.stringify(names);
  expect(names, report).toHaveLength(6);
  expect(names.filter(({ loaded }) => !loaded), "premise: every card shows its image").toEqual([]);
  expect(names.find(({ id }) => id === BATTLE)!.crossings, `premise: the line crosses the battle's name: ${report}`).toBeGreaterThan(0);
  expect(names.find(({ id }) => id === ROOM)!.turned, "premise: the tapped Room lies turned").toBe(true);
  expect(names.filter(({ clear }) => !clear)).toEqual([]);
});

// Red proof: alongEdge in arrowGeometry.ts given the tab's middle for a side edge.
for (const density of ["comfortable", "compact"] as const) {
  for (const [attacker, defender] of [[2, 3], [3, 2]] as const) {
    test(`${density} opponent tabs: an attack from seat ${attacker} on seat ${defender} ends beside the tab, level with its life total`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await load(page, 4, "priority", false, "art_crop", false, 2, (state) => {
        declareAttack(state, 100 + attacker * 100, { type: "Player", data: defender }, defender);
      }, { preferences: { multiplayerBoardLayout: "focused", opponentHudDensity: density } });
      await page.locator('button[data-player-hud="1"]').click();
      await expect(page.getByTestId("player-area-1")).toBeVisible();
      await settle(page);
      const arrow = page.locator(`[data-arrow-key="${100 + attacker * 100}->p${defender}"]`);
      await expect(arrow).toHaveCount(1);
      const tab = await box(page.locator(`button[data-player-hud="${defender}"]`));
      const life = await box(page.locator(`button[data-player-hud="${defender}"] [data-life-total="${defender}"]`));
      const middle = life.y + life.height / 2;
      if (density === "comfortable") {
        expect(Math.abs(middle - tab.y - tab.height / 2), "premise: the life total is away from the tab's middle").toBeGreaterThan(3);
      }
      await expect.poll(async () => Math.abs((await arrowEnds(arrow)).tip.y - middle)).toBeLessThan(1);
      const { tip } = await arrowEnds(arrow);
      expect(attacker < defender ? tab.x - tip.x : tip.x - tab.x - tab.width, "outside the tab").toBeGreaterThan(0);
      expect(outsideBy(tip, tab)).toBeLessThanOrEqual(PLATE_REACH);
    });
  }
}

// Red proof: surfacesOf in ArrowStage.ts naming what lies unseen: the first line then starts or ends there, and
// expectSteadyArrows, which measures the picture too, says so.
for (const [end, seat, width, height] of [["source", 1, 1440, 900], ["target", 0, 812, 375]] as const) {
  test(`an attack declared while its ${end}'s seat is behind a still picture keeps to what the picture shows`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await load(page, 4, "priority", false, "art_crop", true, 4, (state) => {
      // The opponent on seat 1 attacks by itself once the viewer lets the beginning of combat pass; nobody can block.
      const table = state as unknown as { objects: Record<string, { controller: number; tapped: boolean }> };
      for (const permanent of Object.values(table.objects)) permanent.tapped = permanent.controller !== 1;
      Object.assign(state, { active_player: 1, phase: "BeginCombat", priority_passes: [1, 2, 3], priority_pass_count: 3 });
    });
    await expect(page.locator(arrowTone.attack)).toHaveCount(0);
    // A shrunk seat tries its full size again behind its still picture, as when a pile is opened. It waits there for its
    // cards to rest; those frames are kept back until the attack is on screen.
    await page.evaluate((id) => {
      const seat = document.querySelector<HTMLElement>(`[data-testid="${id}"]`)!;
      const real = window.requestAnimationFrame.bind(window);
      const waiting: FrameRequestCallback[] = [];
      // A frame that looks up the seat's own cards is one that waits for them to rest. It asks for itself again.
      const looks = new Set<FrameRequestCallback>();
      let running: FrameRequestCallback | undefined;
      const content = seat.querySelector<HTMLElement>(":scope > [data-tap-through], :scope > .flex-col")!;
      const query = content.querySelectorAll.bind(content);
      content.querySelectorAll = (selector: string) => {
        if (running && selector === "[data-permanent-card]") looks.add(running);
        return query(selector);
      };
      window.requestAnimationFrame = (frame) => {
        if (seat.querySelector(":scope > [data-seat-hold]") && looks.has(frame)) {
          waiting.push(frame);
          return 0;
        }
        return real((time) => {
          running = frame;
          try {
            frame(time);
          } finally {
            running = undefined;
          }
        });
      };
      (window as unknown as { goOn: () => void }).goOn = () => {
        window.requestAnimationFrame = real;
        for (const frame of waiting) real(frame);
      };
    }, `player-area-${seat}`);
    await followArrows(page);
    await page.getByTestId(`player-area-${seat}`).locator(":scope > [data-tap-through], :scope > .flex-col").first().evaluate((content: HTMLElement) => {
      content.style.zoom = "0.5";
      content.setAttribute("data-expanded-groups", "opened");
    });
    const cover = page.locator(`[data-testid="player-area-${seat}"] > [data-seat-hold]`);
    await expect(cover).toHaveCount(1);
    await page.keyboard.press("Space");
    await expect(page.locator(arrowTone.attack)).not.toHaveCount(0);
    // Long enough for every arrow to come out and be followed for a while.
    await page.waitForFunction(() => {
      const lives = Object.values((window as unknown as { __arrows: Record<string, ArrowLife> }).__arrows);
      return lives.length > 0 && lives.every(({ frames, last }) => frames > 30 && last === 1);
    });
    await expect(cover).toHaveCount(1);
    const keys = await page.locator(arrowTone.attack).evaluateAll((all) => all.map((arrow) => (arrow as SVGGElement).dataset.arrowKey!));
    // What shows and what lies unseen under it, for the end in the covered seat.
    const apart = await page.evaluate(({ keys, end }) => keys.map((key) => {
      const id = key.split("->")[end === "source" ? 0 : 1];
      const shown = (window as unknown as { __pictureOf: (id: string) => HTMLElement | undefined }).__pictureOf(id)!.getBoundingClientRect();
      const live = document.querySelector(`[data-seat-held] ${end === "source" ? `[data-permanent-card="${id}"]` : `[data-player-hud="${id.slice(1)}"]`}`)!
        .getBoundingClientRect();
      return Math.hypot(live.x - shown.x, live.y - shown.y);
    }), { keys, end });
    expect(Math.min(...apart), "premise: it lies elsewhere under its picture").toBeGreaterThan(10);
    await expectSteadyArrows(page, keys.length);
    await page.evaluate(() => (window as unknown as { goOn: () => void }).goOn());
    await expect(cover).toHaveCount(0);
    await settle(page);
    await expectSteadyArrows(page, keys.length);
  });
}

for (const [width, height] of [[1920, 1080], [1440, 900], [1024, 768]] as const) {
  // Red proof: freeAttackRoom in attackSlide.ts, which shortens the step to what is free inside the attacker's own area
  // (no room is reserved for it). These rows sit at the line between the seats, so the usual 30px step would cross it.
  test(`2 players ${width}x${height}: a tapped attacker stays inside its own area and never covers opposing name bars`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await load(page, 2, "attack", false, "art_crop", true);
    await point(page, card(page, 100));
    // The corner button crossfades from "Attack with None" to the confirmation, and a press in the first half of that
    // fade is ignored (useCornerPressGuard). Click only once the confirmation's words show and the old label is gone.
    const confirm = page.getByRole("button", { name: "Confirm Attackers (1)", exact: true });
    await settledCornerButton(page, confirm);
    const frames = page.evaluate(async () => {
      const failures: { frame: number; id: string | null }[] = [];
      let excess = 0;
      let tapped = false;
      // What is free ahead of the resting card: the gap to its own area's upper edge, the line between the seats.
      const free = () => {
        const card = document.querySelector<HTMLElement>('[data-permanent-card="100"]')!;
        const top = card.getBoundingClientRect().top - new DOMMatrixReadOnly(getComputedStyle(card).transform).f;
        return Math.max(0, top - document.querySelector('[data-testid="player-area-0"]')!.getBoundingClientRect().top);
      };
      const room = free();
      for (let frame = 0; frame < 180; frame++) {
        const nextFrame = Promise.withResolvers<void>();
        requestAnimationFrame(() => nextFrame.resolve());
        await nextFrame.promise;
        const attacker = document.querySelector<HTMLElement>('[data-permanent-card="100"]')!;
        const a = attacker.getBoundingClientRect();
        const matrix = new DOMMatrixReadOnly(getComputedStyle(attacker).transform);
        excess = Math.max(excess, -matrix.f - free());
        tapped ||= Math.abs(matrix.b) > .01;
        let compared = 0;
        for (const opponent of Array.from(document.querySelectorAll<Element>('[data-testid="player-area-1"] [data-permanent-card]'))) {
          const name = Array.from(opponent.querySelectorAll("span")).find((span) => span.textContent === "Grizzly Bears");
          if (!name) continue;
          compared++;
          const n = name.parentElement!.getBoundingClientRect();
          const overlaps = Math.min(a.right, n.right) - Math.max(a.left, n.left) > .5
            && Math.min(a.bottom, n.bottom) - Math.max(a.top, n.top) > .5;
          for (const x of [n.left + 2, (n.left + n.right) / 2, n.right - 2]) {
            const hit = document.elementFromPoint(x, n.top + n.height / 2);
            if (overlaps || !opponent.contains(hit)) failures.push({ frame, id: opponent.getAttribute("data-permanent-card") });
          }
        }
        if (compared !== 8) failures.push({ frame, id: `expected 8 name bars, measured ${compared}` });
      }
      return { failures, excess, room, tapped };
    });
    await point(page, confirm);
    await page.mouse.move(0, 0);
    const measured = await frames;
    // The attack was declared: the attacker is tapped. Without it the measurements below would prove nothing.
    await expect(card(page, 100)).toHaveAttribute("data-tap-angle", /\S/);
    expect(measured.room, "precondition: a full 30px step would cross the line").toBeLessThan(30);
    // No frame crosses the line: the step is aimed short of it by the spring's first swing.
    expect(measured.excess).toBeLessThanOrEqual(1);
    expect(measured.tapped).toBe(true);
    expect(measured.failures).toEqual([]);
    // Incoming attacks advance toward the viewer's TOP name bars. Outgoing
    // attacks alone could miss this regression by touching only opposing art.
    const defendingPage = await page.context().newPage();
    await defendingPage.setViewportSize({ width, height });
    await load(defendingPage, 2, "block", false, "art_crop");
    const incoming = await defendingPage.evaluate(() => {
      const attacker = document.querySelector<HTMLElement>('[data-permanent-card="200"]')!;
      const a = attacker.getBoundingClientRect();
      const matrix = new DOMMatrixReadOnly(getComputedStyle(attacker).transform);
      const names = Array.from(document.querySelectorAll('[data-testid="player-area-0"] [data-permanent-card]')).flatMap((creature) => {
        const name = Array.from(creature.querySelectorAll("span")).find((span) => span.textContent === "Grizzly Bears");
        if (!name) return [];
        const n = name.parentElement!.getBoundingClientRect();
        return [{
          overlaps: Math.min(a.right, n.right) - Math.max(a.left, n.left) > .5
            && Math.min(a.bottom, n.bottom) - Math.max(a.top, n.top) > .5,
          hit: [n.left + 2, (n.left + n.right) / 2, n.right - 2].every((x) =>
            creature.contains(document.elementFromPoint(x, n.top + n.height / 2))),
        }];
      });
      const room = Math.max(0, document.querySelector('[data-testid="player-area-1"]')!.getBoundingClientRect().bottom - (a.bottom - matrix.f));
      return { dy: matrix.f, room, rotation: matrix.b, names };
    });
    expect(incoming.room, "precondition: a full 30px step would cross the line").toBeLessThan(30);
    expect(incoming.dy).toBeLessThanOrEqual(incoming.room + 1);
    expect(Math.abs(incoming.rotation)).toBeGreaterThan(.01);
    expect(incoming.names).toHaveLength(8);
    expect(incoming.names.every((name) => !name.overlaps && name.hit)).toBe(true);
    await defendingPage.close();
  });
}

for (const touch of [false, true]) {
  test.describe(touch ? "touch" : "mouse", () => {
    test.use({ hasTouch: touch });
    // Red proof: BattlefieldZoneOverflow.tsx's multiplayerOpponent fitted
    // dispatch, BattlefieldRow.tsx FittedCreatures' fit/pile branches and
    // overflow launcher, or BattlefieldZoneDrawer's real BattlefieldRow mount.
    test(`4 players: ${touch ? "tap" : "click"} opens the counted pile for a block target; wide tables show every creature`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await load(page, 4, "block", false, "art_crop", false, CROWD);
      for (const seat of [1, 2, 3]) {
        await expect(pile(page, seat)).toHaveText(`Creatures · ${CROWD}`);
        await expect(page.getByTestId(`player-area-${seat}`).locator("[data-pile-layout] [data-permanent-count]")).toHaveText(`×${CROWD}`);
        await expect(page.getByTestId(`player-area-${seat}`).locator("[data-permanent-card]")).toHaveCount(2); // Front creature and Forest.
      }
      await outlined(card(page, 100), "sky-400");
      await point(page, card(page, 100), touch);
      const pileTotal = page.getByTestId("player-area-1").locator("[data-pile-layout] [data-permanent-count]");
      await point(page, pileTotal, touch);
      await expect(drawer(page)).toBeVisible();
      await settle(page);
      // 207 is absent from the board's single front card, but is a real attack
      // target in the drawer. Choosing it must wire a block, not just inspect.
      const hiddenAttacker = drawer(page).locator('[data-permanent-card="207"]');
      await point(page, hiddenAttacker, touch);
      await point(page, drawer(page).getByRole("button", { name: "Close", exact: true }), touch);
      await expect(drawer(page)).toHaveCount(0);
      await expect(page.getByRole("button", { name: "Confirm Blockers (1)", exact: true })).toBeVisible();
      await point(page, page.getByRole("button", { name: "Confirm Blockers (1)", exact: true }), touch);
      await expectArc(page, "block", card(page, 100), pile(page));
      await page.setViewportSize({ width: 2560, height: 1440 });
      await settle(page);
      for (const seat of [1, 2, 3]) {
        await expect(pile(page, seat)).toHaveCount(0);
        for (const id of ids(seat, false, CROWD)) {
          const creature = card(page, id);
          const r = await box(creature);
          expect(r.x).toBeGreaterThanOrEqual(0);
          expect(r.y).toBeGreaterThanOrEqual(0);
          expect(r.x + r.width).toBeLessThanOrEqual(2560);
          expect(r.y + r.height).toBeLessThanOrEqual(1440);
          // Every name is painted and takes the pointer, not merely mounted.
          const name = creature.getByText("Grizzly Bears", { exact: true }).first();
          const n = await box(name);
          expect(await creature.evaluate((element, p) => element.contains(document.elementFromPoint(p.x, p.y)), { x: n.x + n.width / 2, y: n.y + n.height / 2 })).toBe(true);
        }
      }
    });
  });
}

// Red proof: BattlefieldZoneOverflow.tsx's creatures collapsed=false dispatch
// and BattlefieldRow.tsx's fallback front-card display(entry), not just launcher.
test("iPad portrait 2 players: crowded creature rows retain painted real cards", async ({ browser }) => {
  const context = await browser.newContext({ baseURL: test.info().project.use.baseURL, serviceWorkers: "block", viewport: { width: 768, height: 1024 }, hasTouch: true });
  try {
    const page = await context.newPage();
    await load(page, 2);
    for (const seat of [0, 1]) {
      const creatures = page.getByTestId(`player-area-${seat}`).locator('[data-battlefield-row="creatures"] [data-permanent-card]');
      expect(await creatures.count()).toBeGreaterThan(0);
      const first = creatures.first();
      const r = await box(first);
      expect(r.width).toBeGreaterThan(20);
      expect(r.height).toBeGreaterThan(20);
      await expect(first.getByText("Grizzly Bears", { exact: true }).first()).toBeVisible();
      expect(await first.evaluate((element) => {
        const r = element.getBoundingClientRect();
        return element.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
      })).toBe(true);
    }
  } finally { await context.close(); }
});

async function touchBox(target: Locator, scope: Locator) {
  const r = await box(target);
  expect(r.width).toBeGreaterThanOrEqual(44);
  expect(r.height).toBeGreaterThanOrEqual(44);
  expect(await target.evaluate((element) => {
    const r = element.getBoundingClientRect();
    // Centre and the four edge middles: rounded corners are outside the hit area by design.
    const x = r.left + r.width / 2;
    const y = r.top + r.height / 2;
    return [[x, y], [x, r.top + 4], [x, r.bottom - 4], [r.left + 4, y], [r.right - 4, y]]
      .every(([px, py]) => element.contains(document.elementFromPoint(px, py)));
  })).toBe(true);
  const collisions = await scope.locator("[data-permanent-card], button").evaluateAll((elements, r) => elements.flatMap((element) => {
    const other = element.getBoundingClientRect();
    if (Math.abs(other.x - r.x) < .1 && Math.abs(other.y - r.y) < .1 && Math.abs(other.width - r.width) < .1 && Math.abs(other.height - r.height) < .1) return [];
    return Math.min(other.right, r.x + r.width) - Math.max(other.left, r.x) > .5
      && Math.min(other.bottom, r.y + r.height) - Math.max(other.top, r.y) > .5 ? [element.getAttribute("aria-label") ?? element.getAttribute("data-permanent-card")] : [];
  }), r);
  expect(collisions).toEqual([]);
}
async function fineBox(target: Locator, height: number, horizontalPadding?: number) {
  const r = await box(target);
  expect(r.height).toBeCloseTo(height, 1);
  if (horizontalPadding !== undefined) {
    const textWidth = await target.evaluate((element) => {
      const range = document.createRange();
      // These two buttons have one visible text node, not a cloned control.
      range.selectNodeContents(element);
      return range.getBoundingClientRect().width;
    });
    expect(r.width).toBeCloseTo(textWidth + horizontalPadding, 1);
  }
}
for (const [width, height] of [[1024, 768], [768, 1024]] as const) {
  // Red proof: the three pointer:coarse min-size hunks in
  // BattlefieldZoneOverflow.tsx (launcher, CreatureSummary, drawer Close), and
  // BattlefieldRow.tsx's regroup coarse size/flow header. The fine-pointer half
  // pins the original intrinsic boxes and absolute regroup anchor as well.
  test(`${width}x${height}: four pile controls take 44px centre taps only on coarse pointers; fine boxes stay unchanged`, async ({ browser }) => {
    for (const touch of [false, true]) {
      const context = await browser.newContext({ baseURL: test.info().project.use.baseURL, serviceWorkers: "block", viewport: { width, height }, hasTouch: touch });
      try {
        const page = await context.newPage();
        await load(page, 4, "priority", true, "art_crop", false, CROWD);
        expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(touch);
        const launcher = pile(page);
        if (touch) await touchBox(launcher, page.getByTestId("player-area-1"));
        else await fineBox(launcher, 18, 10);
        await point(page, launcher, touch);
        const panel = drawer(page);
        await expect(panel).toBeVisible();
        await settle(page);
        const close = panel.getByRole("button", { name: "Close", exact: true });
        const total = panel.locator("span[data-board-surface]").first();
        if (touch) {
          await touchBox(close, panel);
          await touchBox(total, panel);
        } else {
          await fineBox(close, 24, 16);
          await fineBox(total, 20);
          const expectedWidth = await total.evaluate((element) => {
            const [icon, stats] = Array.from(element.children);
            return icon.getBoundingClientRect().width + stats.getBoundingClientRect().width + 4 + 16;
          });
          expect((await box(total)).width).toBeCloseTo(expectedWidth, 1);
        }
        if (touch) await point(page, total, true);
        else {
          const r = await box(total);
          await page.mouse.move(r.x + r.width / 2, r.y + r.height / 2);
        }
        await expect(page.getByRole("tooltip").filter({ hasText: /total power and toughness/ })).toBeVisible();
        await point(page, close, touch);
        await expect(panel).toHaveCount(0);
        await point(page, launcher, touch);
        await point(page, panel.getByRole("button", { name: "Expand Grizzly Bears group", exact: true }), touch);
        const regroup = panel.getByRole("button", { name: "Regroup duplicate creature groups", exact: true });
        await settle(page);
        if (touch) await touchBox(regroup, panel);
        else {
          await fineBox(regroup, 28);
          const r = await box(regroup);
          const row = await box(panel.locator('[data-battlefield-row="creatures"]'));
          expect(r.width).toBeCloseTo(28, 1);
          expect(r.x + r.width).toBeCloseTo(row.x + row.width - 4, 1);
          expect(r.y).toBeCloseTo(row.y + 4, 1);
        }
        await point(page, regroup, touch);
        await expect(regroup).toHaveCount(0);
        await expect(panel.getByRole("button", { name: "Expand Grizzly Bears group", exact: true })).toBeVisible();
      } finally { await context.close(); }
    }
  });
}

for (const mode of ["partial", "different targets", "uniform"] as const) {
  test(`art crop: ${mode} attackers keep truthful piles and clear opposing name bars`, async ({ page }) => {
    await page.setViewportSize({ width: 1920, height: 1080 });
    await load(page, 4, "block", false, "art_crop", false, 5, state => {
      for (const id of ids(1, false, 5)) state.objects[id].counters = {};
      if (mode === "partial") state.combat!.attackers = state.combat!.attackers.slice(0, 1);
      if (mode === "different targets") {
        state.combat!.attackers[0].defending_player = 2;
        state.combat!.attackers[0].attack_target = { type: "Player", data: 2 };
      }
    });
    const seat = page.getByTestId("player-area-1");
    const members = seat.locator("[data-permanent-card]").filter({ hasText: "Grizzly Bears" });
    await expect(members).toHaveCount(mode === "uniform" ? 1 : 5);
    await expect(seat.locator("[data-group-visual]")).toHaveCount(mode === "uniform" ? 1 : 0);
    const measured = await members.evaluateAll(cards => cards.map(card => {
      const visual = card.closest("[data-group-visual]") ?? card;
      const matrix = new DOMMatrixReadOnly(getComputedStyle(visual).transform);
      const box = card.getBoundingClientRect();
      const overlaps = Array.from(document.querySelectorAll('[data-testid="player-area-0"] [data-permanent-card]')).some(defender => {
        const name = Array.from(defender.querySelectorAll("span")).find(span => span.textContent === "Grizzly Bears");
        if (!name) return false;
        const n = name.parentElement!.getBoundingClientRect();
        return Math.min(box.right, n.right) - Math.max(box.left, n.left) > .5
          && Math.min(box.bottom, n.bottom) - Math.max(box.top, n.top) > .5;
      });
      const area = card.closest('[data-testid="player-area-1"]')!.getBoundingClientRect();
      const room = Math.max(0, area.bottom - (box.bottom - matrix.f));
      return { id: Number(card.getAttribute("data-permanent-card")), dy: matrix.f, room, ringed: card.querySelector(".ring-orange-400") !== null, overlaps };
    }));
    expect(measured.every(member => !member.overlaps)).toBe(true);
    expect(measured.every(member => member.dy <= member.room + 1)).toBe(true);
    if (mode === "uniform") expect(measured.every(member => member.dy > 0), "the uniform pile steps toward the table").toBe(true);
    expect(measured.find(member => member.id === 200)!.ringed).toBe(true);
    if (mode === "partial") expect(measured.filter(member => member.id !== 200).every(member => !member.ringed && Math.abs(member.dy) < .5)).toBe(true);
    if (mode === "different targets") expect(measured.every(member => member.ringed)).toBe(true);
  });
}


for (const [label, settings] of [
  ["reduced motion alone", { reducedMotion: true, animationSpeed: 1 }],
  ["game speed zero alone", { reducedMotion: false, animationSpeed: 0 }],
] as const) {
  test(`art crop: a counted attacker pile steps straight to its final position with ${label}`, async ({ page }) => {
    await page.setViewportSize({ width: 1920, height: 1080 });
    await load(page, 4, "attack", false, "art_crop", settings, 5, state => {
      for (const id of ids(0)) state.objects[id].counters = {};
    });
    const visual = page.getByTestId("player-area-0").locator("[data-group-visual]");
    await expect(visual).toHaveCount(1);
    await page.evaluate(() => {
      const element = document.querySelector<HTMLElement>('[data-testid="player-area-0"] [data-group-visual]')!;
      const frames: number[] = [];
      const holder = window as unknown as { pileSteps: number[] };
      holder.pileSteps = frames;
      const started = performance.now();
      const look = () => {
        const transform = getComputedStyle(element).transform;
        frames.push(transform === "none" ? 0 : new DOMMatrixReadOnly(transform).f);
        if (performance.now() - started < 1200) requestAnimationFrame(look);
      };
      requestAnimationFrame(look);
    });
    await point(page, page.getByRole("button", { name: "Attack with All", exact: true }));
    await page.waitForTimeout(400);
    const samples = await page.evaluate(() => {
      const holder = window as unknown as { pileSteps: number[] };
      return holder.pileSteps.slice();
    });
    const final = samples.at(-1) ?? 0;
    expect(final, "premise: the counted pile steps toward the table").not.toBe(0);
    expect(samples.some(dy => Math.abs(dy) > 0.5), "the pile moved when the attackers were picked").toBe(true);
    expect(samples.filter(dy => Math.abs(dy) > 0.5 && Math.abs(dy - final) > 0.5), "no frame shows a slide between rest and final").toEqual([]);
  });
}

// Phone gate (375x812, 390x844, 812x375, 568x320, touch). Red proof: FittedCreatures' `stacked` and `buttonOnly` layouts
// in BattlefieldRow.tsx: beside the card, a narrow pane truncates the button to "Crea…" and leaves a speck of a card.
for (const [width, height, layout] of [[375, 812, "stacked"], [390, 844, "stacked"], [812, 375, "button"], [568, 320, "button"]] as const) {
  test(`phone ${width}x${height}, 4 players: each opposing pile shows its whole button and no unreadable card, and opens on a tap`, async ({ browser }) => {
    const context = await browser.newContext({ baseURL: test.info().project.use.baseURL, serviceWorkers: "block", viewport: { width, height }, hasTouch: true, isMobile: true });
    try {
      const page = await context.newPage();
      await load(page, 4, "priority", false, "art_crop", false, CROWD);
      for (const seat of [1, 2, 3]) {
        const area = page.getByTestId(`player-area-${seat}`);
        const launcher = pile(page, seat);
        await expect(launcher).toBeVisible();
        // A pixel is rounding under the counter-zoom; a cut-off label overflows by tens of them.
        expect(await launcher.evaluate((button) => button.scrollWidth - button.clientWidth), "the button's text is whole").toBeLessThanOrEqual(1);
        await expect(area.locator("[data-pile-layout]")).toHaveAttribute("data-pile-layout", layout);
        const faces = area.locator('[data-battlefield-row="creatures"] [data-permanent-card]');
        await expect(faces).toHaveCount(layout === "button" ? 0 : 1);
        if (layout === "stacked") expect((await box(faces.first())).width).toBeGreaterThanOrEqual(60);
      }
      await point(page, pile(page, 1), true);
      await expect(drawer(page)).toBeVisible();
      await point(page, drawer(page).getByRole("button", { name: "Close", exact: true }), true);
      await expect(drawer(page)).toHaveCount(0);
    } finally { await context.close(); }
  });
}
