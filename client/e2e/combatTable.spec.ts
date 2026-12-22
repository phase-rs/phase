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

type LoadMotion = { reducedMotion: boolean; animationSpeed: number };
const MOTION_OFF: LoadMotion = { reducedMotion: true, animationSpeed: 0 };
const MOTION_ON: LoadMotion = { reducedMotion: false, animationSpeed: 1 };
async function load(page: Page, seats: 2 | 3 | 4, scene: Scene = "priority", duplicate = false, display: "art_crop" | "full_card" = "art_crop", motion: boolean | Partial<LoadMotion> = false, crowd = 8, prepare?: (state: CombatTableFixture) => void) {
  const settings: LoadMotion = typeof motion === "boolean"
    ? (motion ? MOTION_ON : MOTION_OFF)
    : { ...MOTION_OFF, ...motion };
  await page.emulateMedia({ reducedMotion: settings.reducedMotion ? "reduce" : "no-preference" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript(({ display, animationSpeed }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: {
      language: "en", cardSize: "medium", multiplayerBoardLayout: "split", multiplayerSplitLayoutNudgeDismissed: true,
      battlefieldCardDisplay: display, tapRotation: "mtga", animationSpeedMultiplier: animationSpeed,
      masterVolume: 0, sfxVolume: 0, musicVolume: 0, cardPreviewMode: "side", boardBackground: "none",
      nativeEngineEnabled: false, priorityPassingMode: "FullControl", logPanelLastChoice: "closed",
      dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true, telemetryEnabled: false,
    } }));
  }, { display, animationSpeed: settings.animationSpeed });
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
test("declaring attackers outlines eligible cards and draws chosen attack arrows", async ({ page }) => {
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
  await page.mouse.move(5, 540);
  await page.evaluate(() => {
    const seen = { lowest: 1, cards: new Set<string>(), stop: false, lastMove: 0, longestPause: 0 };
    (window as unknown as { __crossing: typeof seen }).__crossing = seen;
    document.addEventListener("pointerover", (event) => {
      const id = (event.target as Element).closest("[data-object-id]")?.getAttribute("data-object-id");
      if (id) seen.cards.add(id);
      if (seen.lastMove) seen.longestPause = Math.max(seen.longestPause, event.timeStamp - seen.lastMove);
      seen.lastMove = event.timeStamp;
    }, true);
    const read = () => {
      for (const element of Array.from(document.querySelectorAll("[data-arrow-key]"))) {
        seen.lowest = Math.min(seen.lowest, Number(getComputedStyle(element).opacity));
      }
      if (!seen.stop) requestAnimationFrame(read);
    };
    read();
  });
  // A slow machine can hold the mouse on a card long enough to be a real rest; cross again then.
  for (let attempt = 0; attempt < 8; attempt++) {
    await page.evaluate(() => {
      const seen = (window as unknown as { __crossing: { lowest: number; cards: Set<string>; lastMove: number; longestPause: number } }).__crossing;
      Object.assign(seen, { lowest: 1, lastMove: 0, longestPause: 0 });
      seen.cards.clear();
    });
    for (const stop of stops) await page.mouse.move(stop.x, stop.y);
    await page.mouse.move(5, 540);
    await page.waitForTimeout(600);
    if (await page.evaluate(() => (window as unknown as { __crossing: { longestPause: number } }).__crossing.longestPause) < 150) break;
  }
  const crossing = await page.evaluate(() => {
    const seen = (window as unknown as { __crossing: { lowest: number; cards: Set<string>; stop: boolean; longestPause: number } }).__crossing;
    seen.stop = true;
    return { lowest: seen.lowest, cards: Array.from(seen.cards, Number), longestPause: seen.longestPause };
  });
  expect(crossing.cards).toEqual(expect.arrayContaining(row));
  expect(crossing.longestPause, "the mouse never stood still").toBeLessThan(150);
  expect(crossing.lowest).toBe(1);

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
      .find((element) => element.getBoundingClientRect().width > 0 && !element.closest("[data-seat-hold]"));
    const cardOf = (id: string) => visible(`[data-permanent-card="${id}"]`) ?? visible(`[data-grouped-ids~="${id}"]`);
    const measure = () => {
      const present = new Set<string>();
      for (const arrow of Array.from(document.querySelectorAll<SVGGElement>("[data-arrow-key]"))) {
        const key = arrow.dataset.arrowKey ?? "";
        const line = arrow.querySelector<SVGPathElement>("[data-arrow-line]");
        const head = arrow.querySelector<SVGPathElement>("[data-arrow-head]")?.getScreenCTM();
        const [from, to] = key.split(/->|:/);
        const source = cardOf(from);
        const target = to.startsWith("p") ? visible(`[data-player-hud="${to.slice(1)}"]`) : cardOf(to.replace("o", ""));
        if (!line?.getAttribute("d") || !head || !source || !target) continue;
        present.add(key);
        const life = lives[key] ??= { frames: 0, missing: 0, drawnAs: 0, startOff: 0, tipOff: 0, arrived: false, weakest: null };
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
    expect.soft([life.missing, life.drawnAs, life.weakest], `${key} is born once and never blinks: ${report}`).toEqual([0, 1, 1]);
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
        await expect(page.getByTestId(`player-area-${seat}`).locator("[data-pile-total]")).toHaveText(`×${CROWD}`);
        await expect(page.getByTestId(`player-area-${seat}`).locator("[data-permanent-card]")).toHaveCount(2); // Front creature and Forest.
      }
      await outlined(card(page, 100), "sky-400");
      await point(page, card(page, 100), touch);
      const pileTotal = page.getByTestId("player-area-1").locator("[data-pile-total]");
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
