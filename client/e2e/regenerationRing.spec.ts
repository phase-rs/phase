/// <reference lib="dom" />
import { readdirSync, readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import type { GameEvent, StackEntry, TargetRef } from "../src/adapter/types";
import { openOnlineFixture } from "./onlineGameFixture";

// River Boa ("{G}: Regenerate this creature.") with a regeneration shield takes
// Lightning Bolt ("Lightning Bolt deals 3 damage to any target."). The engine
// reports DamageDealt and then Regenerated { object_id }; the board afterwards
// shows the Boa tapped and undamaged. The effect being built presents that
// regeneration after the new board arrives: a green ring round the Boa with a
// chip reading "↻ Regenerated" for about 0.85 s, and nothing at animation
// speed 0.
//
// Card text (MTGJSON fixtures):
//   River Boa — "{G}: Regenerate this creature." (2/1 Snake)
//   Lightning Bolt — "Lightning Bolt deals 3 damage to any target."

type Json = Record<string, unknown>;

const FIXTURES = new URL("../../crates/engine/tests/fixtures/integration_cards/", import.meta.url);
const contract = (name: string): Json =>
  JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8")) as Json;
const stateUpdate = contract("state_update.json");
const native = (stateUpdate.data as Json).state as Json;
const playerTemplate = (native.players as Json[])[0];
const objectDefaults = contract("game_object.json");

const BOA = 100;
const BOLT = 101;
const CHIP = "↻ Regenerated";
const RING = "[data-regeneration-ring]";
const DURATION_MS = 850;

const VIEWPORTS = [
  { name: "desktop", viewport: { width: 1280, height: 800 }, hasTouch: false, isMobile: false },
  { name: "phone", viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true },
] as const;

const cards: Record<string, Json> = {};
function fixtureCard(key: string): Json {
  const cached = cards[key];
  if (cached) return cached;
  for (const file of readdirSync(FIXTURES)) {
    if (!file.endsWith(".jsonl")) continue;
    const line = readFileSync(new URL(file, FIXTURES), "utf8").split("\n")
      .find((entry) => entry.startsWith(`{"key":${JSON.stringify(key)},`));
    if (line) {
      const parsed = JSON.parse(line) as { card: Json };
      return (cards[key] = parsed.card);
    }
  }
  throw new Error(`no fixture card ${key}`);
}
fixtureCard("river boa");
fixtureCard("lightning bolt");
fixtureCard("sol ring");
fixtureCard("reknit");
fixtureCard("shatter");
fixtureCard("fathom mage");

const fixed = (value: unknown) => {
  if (value == null) return null;
  if (typeof value === "object") return (value as { value: number }).value;
  return Number(value);
};

/** One game object from its fixture, in the adapter contract's state shape. */
function gameObject(key: string, id: number, owner: number, zone: string, overrides: Json = {}): Json {
  const card = fixtureCard(key);
  const power = fixed(card.power);
  const toughness = fixed(card.toughness);
  const color = (card.color_identity as string[] | undefined) ?? [];
  const keywords = (card.keywords as unknown[] | undefined) ?? [];
  const abilities = (card.abilities as unknown[] | undefined) ?? [];
  const triggers = (card.triggers as unknown[] | undefined) ?? [];
  const statics = (card.static_abilities as unknown[] | undefined) ?? [];
  const replacements = (card.replacements as unknown[] | undefined) ?? [];
  return {
    ...objectDefaults, id, card_id: id, owner, controller: owner, zone,
    name: card.name, base_name: card.name,
    card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
    power, base_power: power, toughness, base_toughness: toughness, loyalty: null, base_loyalty: null,
    color, base_color: color,
    keywords, base_keywords: keywords,
    abilities, base_abilities: abilities,
    trigger_definitions: triggers, base_trigger_definitions: triggers,
    static_definitions: statics, base_static_definitions: statics,
    replacement_definitions: replacements, base_replacement_definitions: replacements,
    // Server-sent states mark each card the viewer may see; without it the card
    // is hidden (onlinePiledBlocker.spec.ts:17).
    display_visible_to_viewer: true,
    counters: {}, timestamp: 1, entered_battlefield_turn: 0,
    ...overrides,
  };
}

/** The regeneration shield `regenerate.rs` installs, as the engine serializes it. */
function regenShield(consumed = false): Json {
  return {
    event: "Destroy", execute: null, mode: { type: "Mandatory" },
    valid_card: { type: "SelfRef" }, description: "Regenerate", condition: null,
    shield_kind: "Regeneration", ...(consumed ? { is_consumed: true } : {}),
    expiry: { type: "EndOfTurn" }, origin: "Resolution",
  };
}

/** `permanents` with a regeneration shield on each target, unused or used up. */
function shielded(permanents: Json[], targets: TargetRef[], consumed: boolean): Json[] {
  const ids = new Set(targets.flatMap((target) => ("Object" in target ? [target.Object] : [])));
  return permanents.map((permanent) => ids.has(permanent.id as number)
    ? { ...permanent, replacement_definitions: [regenShield(consumed)] }
    : permanent);
}

/** Seat 0's main phase: River Boa on seat 0's side, intact or after regenerating. */
function boardState(regenerated: boolean, spell = gameObject("lightning bolt", BOLT, 0, "Graveyard")): Json {
  const boa = gameObject("river boa", BOA, 0, "Battlefield", regenerated
    ? { tapped: true, damage_marked: 0, replacement_definitions: [regenShield(true)] }
    : { replacement_definitions: [regenShield(false)] });
  const objects = [boa, spell];
  return {
    ...native,
    rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    format_config: { ...(native.format_config as Json), format: "Vintage", min_players: 2, max_players: 2 },
    players: [0, 1].map((id) => ({
      ...playerTemplate, id, life: 20,
      library: [], hand: [], graveyard: id === spell.owner && spell.zone === "Graveyard" ? [spell.id] : [],
    })),
    seat_order: [0, 1],
    objects: Object.fromEntries(objects.map((entry) => [entry.id as number, entry])),
    battlefield: [BOA],
    stack: [], exile: [], command_zone: [], next_object_id: 900,
    priority_player: 0, priority_passes: [],
    waiting_for: { type: "Priority", data: { player: 0 } },
    priority_passing_modes: { 0: "FullControl" },
  };
}

interface Box { x: number; y: number; width: number; height: number }
interface ChipSnapshot { text: string; box: Box; visible: boolean; onScreen: boolean; naturalWidth: number }
interface RingSnapshot { box: Box; visible: boolean; green: boolean; chip: ChipSnapshot | null }
interface ProbeFrame {
  t: number;
  tapped: boolean;
  pt: string;
  card: Box;
  cardVisible: boolean;
  /** The turn each one is painted with, in degrees. */
  cardAngle: number;
  ringAngle: number | null;
  ring: RingSnapshot | null;
}
interface ProbeTrace {
  start: number;
  viewport: { width: number; height: number };
  mounts: number[];
  frames: ProbeFrame[];
}

/** Samples the ring every frame and records every time a ring subtree mounts. */
async function installProbe(page: Page): Promise<void> {
  await page.evaluate(({ boa, chipText, ringSelector }) => {
    const trace: ProbeTrace = {
      start: performance.now(),
      viewport: { width: window.innerWidth, height: window.innerHeight },
      mounts: [],
      frames: [],
    };
    let running = true;
    const store = { trace, stop: () => { running = false; } };
    (window as unknown as { __regenProbe?: typeof store }).__regenProbe = store;

    const boxOf = (element: Element): Box => {
      const { x, y, width, height } = element.getBoundingClientRect();
      return { x, y, width, height };
    };
    const visible = (element: Element): boolean => {
      const box = boxOf(element);
      const style = getComputedStyle(element);
      return box.width > 0 && box.height > 0 && style.display !== "none"
        && style.visibility !== "hidden" && Number(style.opacity) > 0;
    };
    const onScreen = (element: Element): boolean => {
      const box = boxOf(element);
      return box.x + box.width > 0 && box.y + box.height > 0
        && box.x < window.innerWidth && box.y < window.innerHeight;
    };
    const normalize = (value: string | null | undefined): string =>
      (value ?? "").replace(/\s+/g, " ").trim();

    // Resolve any CSS colour token (rgb, oklch, color(srgb …), hex) to sRGB
    // through a 2D canvas, so Tailwind v4's oklch palette is handled.
    const canvas = document.createElement("canvas");
    const ctx = canvas.getContext("2d");
    const paintIsGreen = (value: string): boolean => {
      if (!ctx) return false;
      for (const token of value.match(/(?:rgba?|oklch|oklab|color)\([^)]*\)|#[0-9a-f]{3,8}\b/gi) ?? []) {
        ctx.fillStyle = "#010203";
        ctx.fillStyle = token;
        const resolved = String(ctx.fillStyle);
        let r = 0, g = 0, b = 0, a = 1;
        const hex = /^#([0-9a-f]{6})([0-9a-f]{2})?$/i.exec(resolved);
        const rgb = /^rgba?\(([^)]+)\)$/i.exec(resolved);
        const srgb = /^color\(srgb\s+([-\d.]+)\s+([-\d.]+)\s+([-\d.]+)(?:\s*\/\s*([-\d.]+))?\)$/i.exec(resolved);
        if (hex) {
          const n = parseInt(hex[1], 16);
          r = (n >> 16) & 255; g = (n >> 8) & 255; b = n & 255;
          if (hex[2]) a = parseInt(hex[2], 16) / 255;
        } else if (rgb) {
          const parts = rgb[1].split(/[,\s/]+/).filter(Boolean).map(Number);
          if (parts.length < 3 || parts.some((part) => Number.isNaN(part))) continue;
          [r, g, b] = parts;
          a = parts[3] ?? 1;
        } else if (srgb) {
          r = Number(srgb[1]) * 255; g = Number(srgb[2]) * 255; b = Number(srgb[3]) * 255;
          a = srgb[4] === undefined ? 1 : Number(srgb[4]);
        } else continue;
        if (a > 0.1 && g > r + 24 && g > b + 12 && g > 100) return true;
      }
      return false;
    };
    const ringIsGreen = (ring: Element, chip: Element | null): boolean => {
      const nodes = [ring, ...Array.from(ring.querySelectorAll("*"))]
        .filter((node) => chip === null || (node !== chip && !chip.contains(node)));
      for (const node of nodes) {
        for (const pseudo of [null, "::before", "::after"] as const) {
          const style = getComputedStyle(node, pseudo);
          const paints = [style.boxShadow, style.backgroundImage];
          if (style.borderTopWidth !== "0px") paints.push(style.borderTopColor);
          if (style.borderRightWidth !== "0px") paints.push(style.borderRightColor);
          if (style.borderBottomWidth !== "0px") paints.push(style.borderBottomColor);
          if (style.borderLeftWidth !== "0px") paints.push(style.borderLeftColor);
          if (style.outlineStyle !== "none" && style.outlineWidth !== "0px") paints.push(style.outlineColor);
          if (style.backgroundColor !== "rgba(0, 0, 0, 0)" && style.backgroundColor !== "transparent") paints.push(style.backgroundColor);
          if (style.stroke !== "none" && style.stroke !== "") paints.push(style.stroke);
          if (style.fill !== "none" && style.fill !== "") paints.push(style.fill);
          if (paints.some((paint) => paint !== "none" && paintIsGreen(paint))) return true;
        }
      }
      return false;
    };

    const ringIn = (node: Node): boolean => node instanceof Element
      && (node.matches(ringSelector) || node.querySelector(ringSelector) !== null);
    let attached = document.querySelector(ringSelector) !== null;
    new MutationObserver((records) => {
      const t = performance.now();
      for (const record of records) {
        for (const node of Array.from(record.addedNodes)) {
          if (ringIn(node)) trace.mounts.push(t);
        }
      }
      const now = document.querySelector(ringSelector) !== null;
      if (now && !attached) trace.mounts.push(t);
      attached = now;
    }).observe(document.documentElement, {
      childList: true, subtree: true, attributes: true, attributeFilter: ["data-regeneration-ring"],
    });

    // The word's width as it would lay out, also when the product hides it.
    const naturalWidth = (chip: HTMLElement): number => {
      const copy = chip.cloneNode(true) as HTMLElement;
      copy.style.display = "";
      copy.style.position = "fixed";
      copy.style.left = "-10000px";
      document.body.appendChild(copy);
      const width = copy.offsetWidth;
      copy.remove();
      return width;
    };

    // Read from the computed styles here, not through the product's own helpers.
    const paintedAngle = (element: Element): number => {
      let matrix = new DOMMatrix();
      for (let node: Element | null = element; node; node = node.parentElement) {
        const style = getComputedStyle(node);
        let own = new DOMMatrix();
        const rotate = style.getPropertyValue("rotate");
        if (/^-?[\d.]+deg$/.test(rotate)) own = own.rotate(parseFloat(rotate));
        if (style.transform && style.transform !== "none") own = own.multiply(new DOMMatrix(style.transform));
        matrix = own.multiply(matrix);
      }
      return (Math.atan2(matrix.b, matrix.a) * 180) / Math.PI;
    };

    const sample = () => {
      if (!running) return;
      const t = performance.now();
      const cardElement = document.querySelector<HTMLElement>(`[data-permanent-card="${boa}"]`);
      const ptElement = cardElement?.querySelector("[data-permanent-pt]");
      const ringElement = document.querySelector<HTMLElement>(ringSelector);
      let ring: RingSnapshot | null = null;
      if (ringElement && cardElement) {
        const candidates = [ringElement, ...Array.from(ringElement.querySelectorAll<HTMLElement>("*"))];
        const chipElement = candidates.filter((node) => normalize(node.textContent) === chipText).pop() ?? null;
        ring = {
          box: boxOf(ringElement),
          visible: visible(ringElement),
          green: ringIsGreen(ringElement, chipElement),
          chip: chipElement ? {
            text: normalize(chipElement.textContent),
            box: boxOf(chipElement),
            visible: visible(chipElement),
            onScreen: onScreen(chipElement),
            naturalWidth: naturalWidth(chipElement),
          } : null,
        };
      }
      trace.frames.push({
        t,
        tapped: cardElement?.hasAttribute("data-tap-angle") ?? false,
        pt: normalize(ptElement?.textContent),
        card: cardElement ? boxOf(cardElement) : { x: 0, y: 0, width: 0, height: 0 },
        cardVisible: cardElement ? visible(cardElement) : false,
        cardAngle: cardElement ? paintedAngle(cardElement) : 0,
        ringAngle: ringElement ? paintedAngle(ringElement) : null,
        ring,
      });
      requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
  }, { boa: BOA, chipText: CHIP, ringSelector: RING });
}

async function readProbe(page: Page): Promise<ProbeTrace> {
  return page.evaluate(() => {
    const probe = (window as unknown as { __regenProbe?: { trace: ProbeTrace; stop: () => void } }).__regenProbe;
    if (!probe) throw new Error("regeneration probe was not installed");
    probe.stop();
    return probe.trace;
  });
}

const aroundBoa = (ring: Box, card: Box): boolean => {
  const dx = Math.abs(ring.x + ring.width / 2 - (card.x + card.width / 2));
  const dy = Math.abs(ring.y + ring.height / 2 - (card.y + card.height / 2));
  return dx <= Math.max(10, card.width * 0.12)
    && dy <= Math.max(10, card.height * 0.12)
    && ring.width >= card.width * 0.8 && ring.width <= card.width * 2 + 32
    && ring.height >= card.height * 0.8 && ring.height <= card.height * 2 + 48;
};
const boxOnScreen = (box: Box, viewport: { width: number; height: number }): boolean =>
  box.x + box.width > 0 && box.y + box.height > 0
  && box.x < viewport.width && box.y < viewport.height;

interface Scenario { trace: ProbeTrace; page: Page }
async function runScenario(page: Page, speed: number): Promise<Scenario> {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.route("https://cards.scryfall.io/**", (route) => route.abort());
  const bolt = gameObject("lightning bolt", BOLT, 0, "Graveyard");
  const target = { Object: BOA };
  const { deliver } = await openOnlineFixture(page, withSpellOnStack([gameObject("river boa", BOA, 0, "Battlefield")], bolt, [target]), {
    database: {}, playerCount: 2, preferences: { animationSpeedMultiplier: speed },
  });
  const boa = page.locator(`[data-permanent-card="${BOA}"]`);
  await expect(boa).toBeVisible({ timeout: 20_000 });
  await expect(boa.locator("[data-permanent-pt]")).toHaveText("2/1");
  expect(await boa.getAttribute("data-tap-angle"), "the Boa starts untapped").toBeNull();
  // Let the board's entrance settle before measuring.
  await page.waitForTimeout(speed === 0 ? 200 : 1200);

  await installProbe(page);
  const events: GameEvent[] = [
    { type: "DamageDealt", data: { source_id: BOLT, target, amount: 3, is_combat: false } },
    { type: "ZoneChanged", data: { object_id: BOLT, from: "Stack", to: "Graveyard" } },
    { type: "Regenerated", data: { object_id: BOA } },
  ];
  deliver(boardState(true, bolt), events);
  await expect(boa).toHaveAttribute("data-tap-angle", /.+/);
  await expect(boa.locator("[data-permanent-pt]")).toHaveText("2/1");
  if (speed > 0) {
    // Wait for the ring to mount, then poll for its removal instead of timing
    // the 850 ms ring; keep sampling to record the silence.
    const ring = page.locator(RING);
    await expect(ring).toHaveCount(1, { timeout: 5_000 });
    await expect(ring).toHaveCount(0, { timeout: 5_000 });
    await page.waitForTimeout(400);
  } else {
    // Speed 0 shows no ring; watch past its would-be life and the silence after it.
    await page.waitForTimeout(1300);
  }
  return { trace: await readProbe(page), page };
}

const settledFirst = (trace: ProbeTrace): number =>
  trace.frames.findIndex((frame) => frame.tapped && frame.pt === "2/1" && frame.cardVisible);

/** `state` with this permanent beside the ones it has. */
function alsoOnBoard(state: Json, permanent: Json): Json {
  return {
    ...state,
    objects: { ...(state.objects as Json), [permanent.id as number]: permanent },
    battlefield: [...(state.battlefield as number[]), permanent.id],
  };
}

/** A board with the Boa's ring up, slowed so it can be probed while it shows. */
async function ringUp(page: Page, waitingFor?: Json, extra?: Json, stackEntries: StackEntry[] = []) {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.route("https://cards.scryfall.io/**", (route) => route.abort());
  const bolt = gameObject("lightning bolt", BOLT, 0, "Graveyard");
  const permanents = [gameObject("river boa", BOA, 0, "Battlefield"), ...(extra ? [extra] : [])];
  const before = withSpellOnStack(permanents, bolt, [{ Object: BOA }]);
  // The last stack entry is the top: old entries resolve after Bolt.
  const { deliver } = await openOnlineFixture(page,
    { ...before, stack: [...stackEntries, ...(before.stack as StackEntry[])] }, {
      database: {}, playerCount: 2, preferences: { animationSpeedMultiplier: 6 },
    });
  const boa = page.locator(`[data-permanent-card="${BOA}"]`);
  await expect(boa).toBeVisible({ timeout: 20_000 });
  await page.waitForTimeout(1200);
  const after = extra ? alsoOnBoard(boardState(true, bolt), extra) : boardState(true, bolt);
  // resolve_top pops each entry as it starts resolving, so Bolt has left the stack
  // and the next entry, if any, is the one resolving while the prompt waits.
  const resolving = waitingFor ? stackEntries.at(-1) : undefined;
  deliver({
    ...after,
    stack: resolving ? stackEntries.slice(0, -1) : [],
    ...(resolving ? { resolving_stack_entry: resolving } : {}),
    ...(waitingFor ? { waiting_for: waitingFor } : {}),
  }, [
    { type: "ZoneChanged", data: { object_id: BOLT, from: "Stack", to: "Graveyard" } },
    { type: "Regenerated", data: { object_id: BOA } },
  ]);
  await expect(page.locator(RING)).toHaveCount(1, { timeout: 8_000 });
  return boa;
}

/** Slides the Boa under the centre of `target`, then reports what is painted there, with the
 *  ring made hittable for one look and untouched again after it. */
async function coverWithRing(page: Page, target: Locator) {
  // A dialog still sliding in would leave the point behind: wait until the target holds still.
  await target.click({ trial: true });
  await target.evaluate((node, boa) => {
    const card = document.querySelector<HTMLElement>(`[data-permanent-card="${boa}"]`)!;
    const to = node.getBoundingClientRect();
    const from = card.getBoundingClientRect();
    card.style.translate = `${to.x + to.width / 2 - (from.x + from.width / 2)}px ${to.y + to.height / 2 - (from.y + from.height / 2)}px`;
    node.setAttribute("data-click-target", "");
    node.addEventListener("click", () => { node.setAttribute("data-clicked-under-ring", ""); }, { capture: true });
  }, BOA);
  const box = (await target.boundingBox())!;
  const point = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  await expect.poll(() => page.evaluate(({ x, y, ringSelector }) => {
    const ring = document.querySelector<HTMLElement>(ringSelector);
    if (!ring) return "no ring";
    const own = ring.style.pointerEvents;
    ring.style.pointerEvents = "auto";
    const top = document.elementFromPoint(x, y);
    ring.style.pointerEvents = own;
    if (!top?.closest(ringSelector)) return "under something";
    const reached = document.elementFromPoint(x, y)?.closest("[data-click-target]");
    return reached ? "ring above, click reaches it" : "ring above, click lands elsewhere";
  }, { ...point, ringSelector: RING }), { message: "the ring paints above it and takes no click", timeout: 3_000 })
    .toBe("ring above, click reaches it");
  return point;
}

const SOL_RING = 102;
const FATHOM_MAGE = 107;
const REKNIT = 108;
const SHATTER = 109;
const BONESPLITTER = 110;
const ARC_TRAIL = 111;
const BOA_COPIES = [BOA, 103, 104, 105];
const CLONE = 106;
const PILE = [...BOA_COPIES, CLONE];

/** `boardState` with these permanents in place of the lone Boa. */
function boardWith(permanents: Json[], spell = gameObject("lightning bolt", BOLT, 0, "Graveyard")): Json {
  const state = boardState(false, spell);
  return {
    ...state,
    objects: Object.fromEntries([spell, ...permanents].map((entry) => [entry.id as number, entry])),
    battlefield: permanents.map((entry) => entry.id),
  };
}

function withSpellOnStack(permanents: Json[], spell: Json, targets: TargetRef[]): Json {
  const id = spell.id as number;
  const entry: StackEntry = {
    id, source_id: id, controller: spell.controller as number,
    kind: { type: "Spell", data: { card_id: spell.card_id as number, ability: { targets } } },
  };
  return { ...boardWith(shielded(permanents, targets, false), { ...spell, zone: "Stack" }), stack: [entry] };
}

/** Opens `initial` with the ring slowed, so it can be probed while it shows. */
async function openSlowed(
  page: Page, initial: Json, options: Partial<Parameters<typeof openOnlineFixture>[2]> = {},
  reducedMotion: "no-preference" | "reduce" = "no-preference",
) {
  await page.emulateMedia({ reducedMotion });
  await page.route("https://cards.scryfall.io/**", (route) => route.abort());
  return openOnlineFixture(page, initial, {
    database: {}, playerCount: 2, ...options,
    preferences: { animationSpeedMultiplier: 6, ...options.preferences },
  });
}

/** Where the ring and `other` come in the paint order at the ring's middle, topmost first. */
async function paintOrder(page: Page, other: string): Promise<{ ring: number; other: number }> {
  return page.evaluate(({ ringSelector, otherSelector }) => {
    const ring = document.querySelector<HTMLElement>(ringSelector)!;
    const under = document.querySelector<HTMLElement>(otherSelector)!;
    const own = [ring.style.pointerEvents, under.style.pointerEvents];
    ring.style.pointerEvents = under.style.pointerEvents = "auto";
    const box = ring.getBoundingClientRect();
    const stack = document.elementsFromPoint(box.x + box.width / 2, box.y + box.height / 2);
    [ring.style.pointerEvents, under.style.pointerEvents] = own;
    return { ring: stack.findIndex((el) => ring.contains(el)), other: stack.indexOf(under) };
  }, { ringSelector: RING, otherSelector: other });
}

async function expectRingAbove(page: Page, other: string) {
  const order = await paintOrder(page, other);
  expect(order.ring, "the ring is painted at its middle").toBeGreaterThanOrEqual(0);
  expect(order.other, `${other} is painted there too`).toBeGreaterThanOrEqual(0);
  expect(order.ring, `the ring lies over ${other}`).toBeLessThan(order.other);
}

/** Hit-test the SVG stroke itself on both sides of a scrollport's top edge. */
async function strokePaint(page: Page, scroller?: string) {
  return page.evaluate(({ ringSelector, scroller }) => {
    const stroke = document.querySelector<SVGRectElement>(`${ringSelector} rect`);
    const matrix = stroke?.getScreenCTM();
    const result = { inside: false, outside: false, crossesEdge: false };
    if (!stroke || !matrix) return result;
    const style = getComputedStyle(stroke);
    if (style.stroke === "none" || Number(style.strokeOpacity) <= 0 || parseFloat(style.strokeWidth) <= 0) return result;
    for (let el: Element | null = stroke; el; el = el.parentElement) {
      if (Number(getComputedStyle(el).opacity) <= 0) return result;
    }
    const ctx = document.createElement("canvas").getContext("2d")!;
    ctx.fillStyle = style.stroke;
    ctx.fillRect(0, 0, 1, 1);
    if (ctx.getImageData(0, 0, 1, 1).data[3] === 0) return result;

    const port = scroller ? document.querySelector(scroller)! : null;
    const edge = port ? port.getBoundingClientRect().top + port.clientTop : 0;
    const box = stroke.getBoundingClientRect();
    result.crossesEdge = box.top < edge - 2 && box.bottom > edge + 2;
    const own = stroke.style.pointerEvents;
    stroke.style.pointerEvents = "visiblePainted";
    const length = stroke.getTotalLength();
    for (let i = 0; i < 32; i++) {
      const { x, y } = stroke.getPointAtLength(length * i / 32).matrixTransform(matrix);
      if (document.elementFromPoint(x, y) !== stroke) continue;
      if (y > edge + 2) result.inside = true;
      if (y < edge - 2) result.outside = true;
    }
    stroke.style.pointerEvents = own;
    return result;
  }, { ringSelector: RING, scroller });
}

async function scrollWordPastTop(page: Page, scroller: string) {
  await page.locator(scroller).evaluate((node, ringSelector) => {
    const chip = document.querySelector(`${ringSelector} [data-regeneration-chip]`)!.getBoundingClientRect();
    const edge = node.getBoundingClientRect().top + node.clientTop;
    node.scrollTop += chip.top + chip.height / 4 - edge;
  }, RING);
}

test("a scrolling creature row clips a partial ring and keeps the whole ring on return", async ({ page }) => {
  const permanents = [
    gameObject("river boa", BOA, 0, "Battlefield", { tapped: true }),
    gameObject("fathom mage", FATHOM_MAGE, 0, "Battlefield"),
  ];
  const bolt = gameObject("lightning bolt", BOLT, 1, "Graveyard");
  const target = { Object: BOA };
  const { deliver } = await openSlowed(page, withSpellOnStack(permanents, bolt, [target]), {
    preferences: { battlefieldCardDisplay: "art_crop", tapRotation: "mtga" },
  }, "reduce");
  const row = '[data-testid="player-area-0"] [data-battlefield-row="creatures"]';
  const scroller = page.locator(row);
  const card = scroller.locator(`[data-permanent-card="${BOA}"]`);
  await expect(card).toBeVisible({ timeout: 20_000 });
  // Constrain the real row so its two cards wrap and the browser scrolls them.
  await page.addStyleTag({ content: `${row} {
    --art-crop-w: 112px !important; --art-crop-h: 84px !important;
    width: 160px !important; height: 114px !important; min-height: 0 !important; max-height: 114px !important;
    flex-wrap: wrap !important; align-content: start !important; align-items: start !important;
    padding: 10px 0 0 !important;
  }` });
  await scroller.evaluate((node) => { (node as HTMLElement).style.overflowY = "auto"; });
  await expect.poll(() => scroller.evaluate((node) => node.scrollHeight - node.clientHeight)).toBeGreaterThan(50);
  deliver(boardWith(shielded(permanents, [target], true), bolt), [
    { type: "DamageDealt", data: { source_id: BOLT, target, amount: 3, is_combat: false } },
    { type: "ZoneChanged", data: { object_id: BOLT, from: "Stack", to: "Graveyard" } },
    { type: "Regenerated", data: { object_id: BOA } },
  ]);
  const chip = page.locator(`${RING} [data-regeneration-chip]`);
  const layer = page.locator(RING).locator("..");
  await expect(chip).toBeVisible({ timeout: 8_000 });
  await expect(layer).toHaveCSS("clip-path", "none");
  await scrollWordPastTop(page, row);
  const box = (await card.boundingBox())!;
  const edge = (await scroller.boundingBox())!.y;
  expect(box.y).toBeLessThan(edge);
  expect(box.y + box.height).toBeGreaterThan(edge);
  await expect(chip).toBeHidden();
  expect(await strokePaint(page, row)).toEqual({ crossesEdge: true, inside: true, outside: false });
  await scroller.evaluate((node) => { node.scrollTop = 0; });
  await expect(chip).toBeVisible();
  await expect(layer).toHaveCSS("clip-path", "none");
});

for (const device of VIEWPORTS) {
  test.describe(device.name, () => {
    test.use({ viewport: device.viewport, hasTouch: device.hasTouch, isMobile: device.isMobile });

    test("regenerated River Boa: green ring and chip hold about 0.85 s on the tapped, undamaged Boa", async ({ page }) => {
      const { trace } = await runScenario(page, 1);
      expect(trace.viewport, "the trace was sampled at the device viewport").toEqual(device.viewport);
      const settled = settledFirst(trace);
      expect(settled, "the board shows the tapped, undamaged Boa").toBeGreaterThanOrEqual(0);
      expect(trace.mounts.length, "the ring mounted").toBeGreaterThan(0);

      const shown = trace.frames.filter((frame) => frame.ring?.visible === true);
      expect(shown.length, "the ring was visible on at least one frame").toBeGreaterThan(0);
      const first = shown[0];
      const last = shown[shown.length - 1];
      expect(trace.frames.indexOf(first), "the ring starts once the new board is shown").toBeGreaterThanOrEqual(settled);
      const duration = last.t - first.t;
      expect(duration, "the ring lasts about 0.85 s").toBeGreaterThanOrEqual(DURATION_MS - 200);
      expect(duration, "the ring lasts about 0.85 s").toBeLessThanOrEqual(DURATION_MS + 200);
      const tail = trace.frames.at(-1)!.t - last.t;
      expect(tail, "the ring is gone before the trace ends").toBeGreaterThan(250);
      expect(trace.frames.at(-1)?.ring ?? null, "the ring is removed, not left hidden").toBeNull();

      expect(Math.max(...shown.map((frame) => Math.abs(frame.cardAngle))), "the Boa is turned under the ring")
        .toBeGreaterThan(5);
      // Fonts differ between machines, so only the limit is checked here: the word
      // never shows on a card narrower than it. The unit tests cover when it shows.
      const card = page.locator(`[data-permanent-card="${BOA}"]`);
      const cardWidth = await card.evaluate((node) => (node as HTMLElement).offsetWidth);
      for (const frame of shown) {
        const ring = frame.ring!;
        expect(frame.tapped, "the board is tapped under the ring").toBe(true);
        expect(frame.pt, "the Boa is undamaged under the ring").toBe("2/1");
        expect(frame.cardVisible, "the Boa is on screen under the ring").toBe(true);
        expect(ring.green, "the ring paints green").toBe(true);
        expect(ring.chip?.text, "the chip reads ↻ Regenerated").toBe(CHIP);
        expect(ring.chip!.naturalWidth, "the word was measured").toBeGreaterThan(0);
        if (ring.chip!.naturalWidth > cardWidth) {
          expect(ring.chip?.visible, "no word on a card narrower than it").toBe(false);
        }
        if (ring.chip?.visible) {
          expect(ring.chip.onScreen, "the word is on screen").toBe(true);
          expect(ring.chip.box.width, "the word never passes the card's edges").toBeLessThanOrEqual(cardWidth);
        }
        // The ring turns with the card; one frame of lag between the two readings is allowed.
        const before = trace.frames[Math.max(0, trace.frames.indexOf(frame) - 1)].cardAngle;
        expect(frame.ringAngle!, "the ring turns with the card")
          .toBeGreaterThanOrEqual(Math.min(before, frame.cardAngle) - 3);
        expect(frame.ringAngle!, "the ring turns with the card")
          .toBeLessThanOrEqual(Math.max(before, frame.cardAngle) + 3);
        expect(aroundBoa(ring.box, frame.card), "the ring is centred on the Boa").toBe(true);
        expect(boxOnScreen(ring.box, trace.viewport), "the ring is on screen").toBe(true);
      }

      // A card with clear room for the word shows it. A narrower card (a phone's, or a wider font) skips
      // this; the unit tests cover when the word shows.
      if (shown[0].ring!.chip!.naturalWidth + 12 <= cardWidth) {
        expect(shown.some((frame) => frame.ring!.chip?.visible), "the word shows on a card with room for it").toBe(true);
      }
      const boa = page.locator(`[data-permanent-card="${BOA}"]`);
      await expect(boa).toHaveAttribute("data-tap-angle", /.+/);
      await expect(boa.locator("[data-permanent-pt]")).toHaveText("2/1");
      await expect(page.locator(RING)).toHaveCount(0);
      await expect(page.getByText(CHIP, { exact: true })).toHaveCount(0);
    });

    test("no ring round a Boa scrolled out of its row, and the ring again once it shows", async ({ page }) => {
      const boa = await ringUp(page);
      await boa.evaluate((node) => {
        const card = node as HTMLElement;
        card.closest<HTMLElement>("[data-battlefield-row]")!.style.overflowY = "auto";
        card.style.translate = `0 -${card.closest("[data-battlefield-row]")!.getBoundingClientRect().height + card.offsetHeight}px`;
      });
      await expect(page.locator(RING)).toHaveCount(0, { timeout: 2_000 });
      // Still mounted and inside the window: only the row hides it.
      const hidden = (await boa.boundingBox())!;
      expect(hidden.y + hidden.height, "the clipped Boa is inside the window").toBeGreaterThan(0);
      expect(hidden.y, "the clipped Boa is inside the window").toBeLessThan(device.viewport.height);
      await boa.evaluate((node) => { (node as HTMLElement).style.translate = ""; });
      await expect(page.locator(RING)).toHaveCount(1, { timeout: 2_000 });
    });

    test("the ring lies over a dialog and takes none of its clicks", async ({ page }) => {
      // Fathom Mage: "Whenever a +1/+1 counter is put on this creature, you may draw a card."
      // It has just received a +1/+1 counter, so its trigger is on the stack.
      const mage = gameObject("fathom mage", FATHOM_MAGE, 0, "Battlefield", {
        counters: { P1P1: 1 }, power: 2, toughness: 2,
      });
      const trigger: StackEntry = {
        id: 890, source_id: FATHOM_MAGE, controller: 0,
        kind: { type: "TriggeredAbility", data: {
          source_id: FATHOM_MAGE, source_name: "Fathom Mage",
          description: "Whenever a +1/+1 counter is put on this creature, you may draw a card.",
          ability: { targets: [], description: "Draw a card." },
        } },
      };
      await ringUp(page, { type: "OptionalEffectChoice", data: { player: 0, source_id: FATHOM_MAGE, description: "Draw a card." } },
        mage, [trigger]);
      const button = page.getByRole("dialog").getByRole("button", { name: "Yes", exact: true });
      await expect(button).toBeVisible();
      const point = await coverWithRing(page, button);
      await page.mouse.click(point.x, point.y);
      await expect(page.locator("[data-clicked-under-ring]")).toHaveCount(1);
      await expect(page.locator(RING), "the ring was still up at the click").toHaveCount(1);
    });

    test("the ring lies over the player's life plate and takes none of its clicks", async ({ page }) => {
      await ringUp(page);
      const plate = page.locator('[data-player-hud="0"]').first();
      const point = await coverWithRing(page, plate);
      await page.mouse.click(point.x, point.y);
      await expect(page.locator("[data-clicked-under-ring]")).toHaveCount(1);
      await expect(page.locator(RING), "the ring was still up at the click").toHaveCount(1);
    });

    test("the ring paints above the hit flash's particle canvas", async ({ page }) => {
      await ringUp(page);
      await expectRingAbove(page, "canvas[data-particle-canvas]");
    });

    test("a regenerated River Boa wears the ring over its open attachment fan", async ({ page }) => {
      const equipped = (tapped: boolean) => [
        gameObject("river boa", BOA, 0, "Battlefield", { tapped, power: 4, attachments: [BONESPLITTER] }),
        gameObject("bonesplitter", BONESPLITTER, 0, "Battlefield", { attached_to: { type: "Object", data: BOA } }),
      ];
      const bolt = gameObject("lightning bolt", BOLT, 1, "Graveyard");
      const target = { Object: BOA };
      const { deliver } = await openSlowed(page, withSpellOnStack(equipped(false), bolt, [target]), {
        viewerInteraction: {
          waitingForKind: { code: "choose", terminal: false, simultaneous: null },
          authorizedSubmitters: [0], canSubmit: true, autoPassRecommended: false, opportunities: [],
          attachmentFans: {}, availability: { type: "inputRequired" },
          attachmentViews: { [BOA]: { hostId: BOA, cards: [{ objectId: BONESPLITTER, submission: null }] } },
        },
      });
      await expect(page.locator(`[data-stack-entry="${BOLT}"]`)).toHaveCount(1, { timeout: 20_000 });
      const host = page.locator(`[data-permanent-card="${BOA}"]`);
      await host.getByRole("button", { name: "View River Boa's attached card" }).click({ timeout: 20_000 });
      const fan = page.locator("[data-attachment-fan]");
      const face = `[data-attachment-fan] [data-object-id="${BOA}"]`;
      await expect(fan.locator(`[data-object-id="${BONESPLITTER}"]`)).toBeVisible();
      await expect(page.locator(face)).toBeVisible();
      deliver(boardWith(shielded(equipped(true), [target], true), bolt), [
        { type: "DamageDealt", data: { source_id: BOLT, target, amount: 3, is_combat: false } },
        { type: "ZoneChanged", data: { object_id: BOLT, from: "Stack", to: "Graveyard" } },
        { type: "Regenerated", data: { object_id: BOA } },
      ]);
      await expect(page.locator(RING)).toHaveCount(1, { timeout: 8_000 });
      expect(aroundBoa((await page.locator(RING).boundingBox())!, (await page.locator(face).boundingBox())!)).toBe(true);
      await expectRingAbove(page, face);
      await expect.poll(async () => (await strokePaint(page)).inside).toBe(true);
      await expect(page.locator(`[data-graveyard-pile="1"][data-grouped-ids~="${BOLT}"]`)).not.toHaveCount(0);
    });

    test("a Sol Ring in the open support drawer wears the ring and hides the word when scrolled", async ({ page }) => {
      const solRing = (tapped: boolean, consumed = false) => gameObject("sol ring", SOL_RING, 0, "Battlefield", {
        tapped, ...(consumed ? { replacement_definitions: [regenShield(true)] } : {}),
      });
      // Reknit has resolved (it is in player 0's graveyard) and shielded the Sol Ring;
      // the opponent's Shatter is still on the stack and makes it regenerate.
      const target = { Object: SOL_RING };
      const shatter = gameObject("shatter", SHATTER, 1, "Graveyard");
      const reknit = gameObject("reknit", REKNIT, 0, "Graveyard");
      const resolved = (): Json => {
        const state = boardWith([solRing(true, true)], reknit);
        return {
          ...state,
          objects: { ...(state.objects as Json), [SHATTER]: shatter },
          players: (state.players as Json[]).map((player) => player.id === 1
            ? { ...player, graveyard: [SHATTER] } : player),
        };
      };
      const before = withSpellOnStack([solRing(false)], shatter, [target]);
      const { deliver } = await openSlowed(page, {
        ...before,
        objects: { ...(before.objects as Json), [REKNIT]: reknit },
        players: (before.players as Json[]).map((player) => player.id === 0
          ? { ...player, graveyard: [REKNIT] } : player),
      }, {
        preferences: { collapseSupport: "on", battlefieldCardDisplay: "art_crop" },
      }, "reduce");
      await page.getByTestId("player-area-0").locator("[data-zone-summary] > button").first().click({ timeout: 20_000 });
      const card = `[data-battlefield-drawer] [data-permanent-card="${SOL_RING}"]`;
      await expect(page.locator(card)).toBeVisible();
      await page.waitForTimeout(600);
      // Shatter's destroy is replaced during its resolution, before it leaves the stack.
      deliver(resolved(), [
        { type: "Regenerated", data: { object_id: SOL_RING } },
        { type: "ZoneChanged", data: { object_id: SHATTER, from: "Stack", to: "Graveyard" } },
      ]);
      await expect(page.locator(RING)).toHaveCount(1, { timeout: 8_000 });
      await expect(page.locator(RING)).toBeVisible();
      await expectRingAbove(page, card);
      // A real click at the ring's middle reaches the card under it. It is stopped there, so that a
      // phone opens no card preview over the drawer's controls.
      await page.locator(card).evaluate((node) =>
        node.addEventListener("click", (event) => {
          event.stopPropagation();
          node.setAttribute("data-clicked-under-ring", "");
        }, { capture: true }));
      const box = (await page.locator(RING).boundingBox())!;
      await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
      await expect(page.locator(`${card}[data-clicked-under-ring]`)).toHaveCount(1);
      await expect(page.locator(RING), "the ring is still up at the click").toHaveCount(1);
      await page.locator(card).click({ trial: true });
      const chip = page.locator(`${RING} [data-regeneration-chip]`);
      await expect(chip).toBeVisible();
      const scrollport = "[data-battlefield-drawer] [data-card-swing-clip]";
      const scroller = page.locator(scrollport);
      await scroller.evaluate((node) => {
        (node.firstElementChild as HTMLElement).style.marginBottom = `${node.clientHeight}px`;
      });
      await scrollWordPastTop(page, scrollport);
      await expect(chip).toBeHidden();
      await expect(page.locator(RING)).toBeVisible();
      expect(await strokePaint(page, scrollport)).toEqual({ crossesEdge: true, inside: true, outside: false });
      await scroller.evaluate((node) => { node.scrollTop = 0; });
      await expect(chip).toHaveText(CHIP);
      await expect(chip).toBeVisible();
      expect(await chip.evaluate((node) => {
        const scroller = document.querySelector("[data-battlefield-drawer] [data-card-swing-clip]")!;
        const clip = scroller.getBoundingClientRect();
        const { top, right, bottom, left } = node.getBoundingClientRect();
        const x = clip.left + scroller.clientLeft;
        const y = clip.top + scroller.clientTop;
        return left >= x && right <= x + scroller.clientWidth && top >= y && bottom <= y + scroller.clientHeight;
      }), "the whole word fits in the drawer again").toBe(true);
      await page.locator("[data-battlefield-drawer] button").first().click();
      await expect(page.locator("[data-battlefield-drawer]")).toHaveCount(0);
    });

    for (const [title, members] of [
      ["a Boa under the top of a pile rings the pile's card", 1],
      ["two Boas of one pile wear one ring", 2],
    ] as const) {
      test(title, async ({ page }) => {
        const source = members === 1 ? BOLT : ARC_TRAIL;
        const clone = gameObject("clone", CLONE, 0, "Battlefield");
        const cloneBase = Object.fromEntries(Object.entries(clone).filter(([key]) => key.startsWith("base_")));
        const permanents = [
          ...BOA_COPIES.map((id) => gameObject("river boa", id, 0, "Battlefield", { tapped: true })),
          // Clone entered as a copy of a Boa. Four cards in this deck were printed as River Boa.
          gameObject("river boa", CLONE, 0, "Battlefield", { ...cloneBase, tapped: true }),
        ];
        const spell = gameObject(members === 1 ? "lightning bolt" : "arc trail", source, 0, "Graveyard");
        const targets = BOA_COPIES.slice(1, 1 + members).map((Object) => ({ Object }));
        const { deliver } = await openSlowed(page, withSpellOnStack(permanents, spell, targets));
        await expect(page.locator(`[data-stack-entry="${source}"]`)).toHaveCount(1, { timeout: 20_000 });
        const shared = page.locator("[data-permanent-card][data-grouped-ids]");
        await expect(shared, "the five Boas are one pile").toHaveCount(1, { timeout: 20_000 });
        for (const target of targets) {
          await expect(page.locator(`[data-permanent-card="${target.Object}"]`)).toHaveCount(0);
        }
        expect((await shared.getAttribute("data-grouped-ids"))?.split(" ").map(Number).sort()).toEqual([...PILE].sort());
        await page.waitForTimeout(1200);
        // Bolt hits one shielded Boa. Arc Trail hits two distinct shielded Boas before either regenerates.
        const damage = members === 1 ? [3] : [2, 1];
        deliver(boardWith(shielded(permanents, targets, true), spell), [
          ...targets.map((target, i): GameEvent => ({
            type: "DamageDealt", data: { source_id: source, target, amount: damage[i], is_combat: false },
          })),
          { type: "ZoneChanged", data: { object_id: source, from: "Stack", to: "Graveyard" } },
          ...targets.map(({ Object }): GameEvent => ({ type: "Regenerated", data: { object_id: Object } })),
        ]);
        // Each hit is its own slowed step, and the rings start after the last one.
        await expect(page.locator(RING)).toHaveCount(1, { timeout: 20_000 });
        // Watched over several frames: a second ring would mount beside the first.
        await page.waitForTimeout(500);
        await expect(page.locator(RING)).toHaveCount(1);
        expect(aroundBoa((await page.locator(RING).boundingBox())!, (await shared.boundingBox())!),
          "the ring is centred on the pile's card").toBe(true);
        await expect(page.locator(`[data-graveyard-pile="0"][data-grouped-ids~="${source}"]`)).not.toHaveCount(0);
      });
    }

    test("animation speed 0: regeneration mounts no ring and shows no chip", async ({ page }) => {
      const { trace } = await runScenario(page, 0);
      expect(trace.viewport, "the trace was sampled at the device viewport").toEqual(device.viewport);
      const settled = settledFirst(trace);
      expect(settled, "the board shows the tapped, undamaged Boa").toBeGreaterThanOrEqual(0);
      expect(trace.mounts, "no ring ever mounts").toEqual([]);
      expect(trace.frames.filter((frame) => frame.ring !== null), "no ring is present on any frame").toEqual([]);
      const last = trace.frames.at(-1);
      expect(last?.tapped, "the board is tapped afterwards").toBe(true);
      expect(last?.pt, "the Boa is undamaged afterwards").toBe("2/1");
      expect(last!.t - trace.frames[settled].t, "watched for longer than the 0.85 s ring").toBeGreaterThan(1100);

      const boa = page.locator(`[data-permanent-card="${BOA}"]`);
      await expect(boa).toHaveAttribute("data-tap-angle", /.+/);
      await expect(boa.locator("[data-permanent-pt]")).toHaveText("2/1");
      await expect(page.locator(RING)).toHaveCount(0);
      await expect(page.getByText(CHIP, { exact: true })).toHaveCount(0);
    });
  });
}
