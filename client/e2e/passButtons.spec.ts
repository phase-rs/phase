// The pass buttons read the engine's published `derived.pass_destination` through the shipped Load Game State UI and the
// real WASM adapter: the destination below is computed by the engine, not injected. States carry the seat count in
// `format_config`, and a populated hand and board; the "already passed" state is reached by a real pass.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import type { Player } from "../src/adapter/types";
import { expectCleanPanel, measureCornerPanel } from "./cornerPanelAudit";
import { BOLT_SAVE, database as phoneCards } from "./phoneLayoutState";
import { openOnlineFixture } from "./onlineGameFixture";

const read = (path: string) => JSON.parse(readFileSync(new URL(path, import.meta.url), "utf8"));
const envelope = read("../../fixtures/adapter-contract/state_update.json");
const native = envelope.data.state;
const template = native.players[0];
const objectDefaults = read("../../fixtures/adapter-contract/game_object.json");

const game = (locale: string) => read(`../src/i18n/locales/${locale}/game.json`);

type CardName = "forest" | "grizzly bears" | "calming licid" | "convulsing licid" | "lightning bolt";
type EndCost = { type: "Cost"; shards: string[]; generic: number };
interface CardData {
  name: string;
  mana_cost: unknown;
  card_type: { supertypes: string[]; core_types: string[]; subtypes: string[] };
  power: unknown;
  toughness: unknown;
  loyalty?: string | null;
  defense?: string | null;
  oracle_text: string | null;
  keywords?: unknown[];
  abilities?: unknown[];
  triggers?: unknown[];
  static_abilities?: unknown[];
  replacements?: unknown[];
  color_identity?: string[];
}
const fixtureCard = (key: string): CardData => {
  const lines = readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8").split("\n");
  const line = lines.find((entry) => entry.startsWith(`{"key":${JSON.stringify(key)},`));
  if (!line) throw new Error(`Missing card fixture: ${key}`);
  const parsed: unknown = JSON.parse(line);
  if (typeof parsed === "object" && parsed !== null && "card" in parsed && typeof parsed.card === "object" && parsed.card !== null) {
    return parsed.card as CardData;
  }
  throw new Error(`Malformed card fixture: ${key}`);
};
const CARD_IDS: Record<CardName, number> = { forest: 1, "grizzly bears": 2, "calming licid": 3, "convulsing licid": 4, "lightning bolt": 5 };
const database: Record<CardName, CardData> = {
  forest: {
    name: "Forest", mana_cost: { type: "NoCost" }, card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: "2", toughness: "2", loyalty: null, defense: null, oracle_text: "",
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "calming licid": fixtureCard("calming licid"),
  "convulsing licid": fixtureCard("convulsing licid"),
  "lightning bolt": fixtureCard("lightning bolt"),
};
const ptNumber = (value: unknown): number | null => {
  if (value === null || value === undefined) return null;
  if (typeof value === "object" && "value" in value && typeof value.value === "number") return value.value;
  return Number(value);
};
/** The activated ability's continuous effect and its CR 116.2c end cost, read from the card fixture. */
const licidParts = (card: CardData): { modifications: unknown[]; endCost: EndCost } => {
  const ability = card.abilities?.[0];
  if (!ability || typeof ability !== "object" || !("effect" in ability)) throw new Error(`${card.name}: missing activated ability`);
  const effect = ability.effect;
  if (!effect || typeof effect !== "object" || !("static_abilities" in effect) || !("end_cost" in effect)) throw new Error(`${card.name}: missing continuous effect`);
  if (!Array.isArray(effect.static_abilities)) throw new Error(`${card.name}: missing static abilities`);
  const first = effect.static_abilities[0];
  if (!first || typeof first !== "object" || !("modifications" in first) || !Array.isArray(first.modifications)) throw new Error(`${card.name}: missing modifications`);
  const cost = effect.end_cost;
  if (!cost || typeof cost !== "object" || !("type" in cost) || cost.type !== "Cost" || !("shards" in cost) || !Array.isArray(cost.shards) || !("generic" in cost) || typeof cost.generic !== "number") {
    throw new Error(`${card.name}: missing end cost`);
  }
  const shards = cost.shards.filter((shard): shard is string => typeof shard === "string");
  if (shards.length !== cost.shards.length) throw new Error(`${card.name}: invalid end cost`);
  return { modifications: first.modifications, endCost: { type: "Cost", shards, generic: cost.generic } };
};
function object(name: CardName, id: number, owner: number, zone: "Hand" | "Battlefield" | "Library" | "Stack") {
  const card = database[name];
  const power = ptNumber(card.power);
  const toughness = ptNumber(card.toughness);
  const color = name === "forest" ? [] : name === "grizzly bears" ? ["Green"] : (card.color_identity ?? []);
  return {
    ...objectDefaults, id, card_id: CARD_IDS[name], owner, controller: owner, zone,
    name: card.name, base_name: card.name, card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
    power, base_power: power, toughness, base_toughness: toughness, loyalty: null, base_loyalty: null,
    color, base_color: color,
    keywords: card.keywords ?? [], base_keywords: card.keywords ?? [],
    abilities: card.abilities ?? [], base_abilities: card.abilities ?? [],
    trigger_definitions: card.triggers ?? [], base_trigger_definitions: card.triggers ?? [],
    static_definitions: card.static_abilities ?? [], base_static_definitions: card.static_abilities ?? [],
    replacement_definitions: card.replacements ?? [], base_replacement_definitions: card.replacements ?? [],
    counters: {}, timestamp: 1, entered_battlefield_turn: 0,
  };
}

/** A cast Lightning Bolt with one legal target (CR 115.4), using its parsed printed effect. */
function bolt(id: number, target: { Player: number } | { Object: number }, caster = 0) {
  const card = database["lightning bolt"];
  const printed = card.abilities?.[0];
  if (!printed || typeof printed !== "object" || !("effect" in printed)) throw new Error("Missing Lightning Bolt's spell effect");
  const spell = object("lightning bolt", id, caster, "Stack");
  const entry = {
    id, source_id: id, controller: caster,
    kind: { type: "Spell", data: {
      card_id: spell.card_id, actual_mana_spent: 1, casting_variant: "Normal",
      ability: { effect: printed.effect, source_id: id, controller: caster, targets: [target], description: card.oracle_text },
    } },
  };
  return { spell, entry };
}

function state(seats: number, phase: string, { populated = false, active = 0, stack = false, yields = false } = {}) {
  const objects = populated ? [
    ...Array.from({ length: 7 }, (_, i) => object("forest", 10 + i, 0, "Hand")),
    ...Array.from({ length: seats }, (_, seat) => object("grizzly bears", 101 + seat, seat, "Battlefield")),
    // A seat that draws from an empty library loses, so the Upkeep to Draw cases keep every library non-empty.
    ...Array.from({ length: seats * 5 }, (_, i) => object("forest", 200 + i, Math.floor(i / 5), "Library")),
  ] : [];
  const pending = stack ? bolt(400, { Player: 1 }) : null;
  if (pending) objects.push(pending.spell);
  return {
    ...native, rng_seed: 1, turn_number: 3, active_player: active, phase,
    // Standard is a fixed two-seat format (the engine rejects other counts); 3 and 4 seats are Free-for-All with that many seats.
    format_config: { ...native.format_config, format: seats > 2 ? "FreeForAll" : native.format_config.format, min_players: 2, max_players: seats },
    players: Array.from({ length: seats }, (_, id) => ({
      ...template, id, graveyard: [],
      library: populated ? objects.filter((o) => o.zone === "Library" && o.owner === id).map((o) => o.id) : [],
      hand: populated && id === 0 ? objects.filter((o) => o.zone === "Hand").map((o) => o.id) : [],
    })),
    seat_order: Array.from({ length: seats }, (_, id) => id),
    objects: Object.fromEntries(objects.map((o) => [o.id, o])),
    battlefield: objects.filter((o) => o.zone === "Battlefield").map((o) => o.id),
    stack: pending ? [pending.entry] : [],
    // A standing yield makes the status row's "Auto-passing" chip render (it renders nothing without one).
    ...(yields ? { priority_yields: [{ player: 0, target: { ThisObject: { source_id: pending?.spell.id ?? 101, incarnation: null } } }] } : {}),
    exile: [], command_zone: [], next_object_id: 500,
    priority_player: 0, priority_passes: [],
    waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

type Observation = Window & {
  passCompleted: string[]; passPending: number; passAsked: number;
  /** While set, the viewer's pass is kept from the engine; `releasePass` hands it over. */
  holdPass?: boolean; releasePass?: () => void;
};

/** Records which typed actions the engine worker has completed, and how many requests are still in flight (as stackReview.spec.ts does). */
async function observeEngine(page: Page) {
  await page.addInitScript(() => {
    const seen = window as unknown as Observation;
    seen.passCompleted = [];
    seen.passPending = 0;
    seen.passAsked = 0;
    type Reply = { id?: number; type?: string; data?: { kind?: string; outcome?: { status?: string } } };
    type Request = { id?: number; type?: string; request?: { command?: { kind: string; action?: { type?: string } } } };
    const workers = new WeakMap<Worker, Map<number, string | null>>();
    const send = Worker.prototype.postMessage as (...args: unknown[]) => void;
    Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
      const request = args[0] as Request | null;
      const asked = request?.type === "mutateLocal" ? request.request?.command : undefined;
      // The viewer's pass goes as the submission the engine offered, or as the plain action.
      const passes = asked?.kind === "interaction" || (asked?.kind === "action" && asked.action?.type === "PassPriority");
      if (passes || asked?.action?.type === "SetAutoPass") seen.passAsked++;
      if (passes && seen.holdPass) {
        seen.holdPass = false;
        seen.releasePass = () => send.apply(this, args);
      } else send.apply(this, args);
      if (typeof request?.id !== "number") return;
      let pending = workers.get(this);
      if (!pending) {
        const requests = new Map<number, string | null>();
        pending = requests;
        workers.set(this, requests);
        this.addEventListener("message", (event: MessageEvent) => {
          const reply = event.data as Reply | null;
          if (typeof reply?.id !== "number" || (reply.type !== "result" && reply.type !== "error")) return;
          const action = requests.get(reply.id);
          if (action === undefined) return;
          requests.delete(reply.id);
          seen.passPending--;
          if (reply.type === "result" && action && reply.data?.kind === "completed" && reply.data.outcome?.status === "applied") seen.passCompleted.push(action);
        });
      }
      const command = request.type === "mutateLocal" ? request.request?.command : undefined;
      if (!pending.has(request.id)) {
        pending.set(request.id, command?.kind === "action" ? (command.action?.type ?? null) : null);
        seen.passPending++;
      }
    };
  });
}

async function load(page: Page, st: unknown, language = "en", fullControl = false, speed = 0, cards: unknown = database) {
  await page.route("**/card-data.json", (r) => r.fulfill({ json: cards }));
  await page.route("**/scryfall-data.json", (r) => r.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (r) => r.fulfill({ json: {} }));
  await page.addInitScript(({ language, fullControl, speed }) => localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: {
    language, multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier: speed, masterVolume: 0, sfxVolume: 0,
    musicVolume: 0, cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false,
    ...(fullControl ? { priorityPassingMode: "FullControl" } : {}) } })), { language, fullControl, speed });
  await page.goto("/");
  // The load dialog is localized too, so its labels come from the same catalog.
  const menu = read(`../src/i18n/locales/${language}/menu.json`);
  await page.getByRole("button", { name: menu.home.load.title, exact: true }).click();
  await page.getByRole("textbox").fill(typeof st === "string" ? st : JSON.stringify(st));
  await page.getByRole("button", { name: menu.loadState.load, exact: true }).click();
  await page.getByTestId("player-area-0").waitFor();
}

/** The passes and Pass turns the page has asked the engine for on the viewer's behalf: the AI seats send theirs another way. */
const viewerPasses = (page: Page) => page.evaluate(() => (window as unknown as Observation).passAsked);

/**
 * Passes by the main button and presses again by click, Space and Enter, on the page and on the button: it takes none of
 * them, and nothing beside it does either. The pass is held back from the engine meanwhile, so no answer can come first.
 */
async function passAndPressAgain(page: Page, label: string) {
  const button = page.locator('[data-action-button-panel] [data-corner-slot="main"]:not(.corner-action-fading *)');
  await expect(button).toHaveText(label);
  await expect(button).toBeEnabled();
  const box = (await button.boundingBox())!;
  const at = [box.x + box.width / 2, box.y + box.height / 2] as const;
  await page.evaluate(() => { (window as unknown as Observation).holdPass = true; });
  await page.mouse.click(...at);
  await expect(button).toHaveAttribute("aria-disabled", "true");
  // End turn, or Pass All on another player's turn, is off from the press.
  await expect(page.locator('[data-action-button-panel] [data-corner-slot="turn"]:not(.corner-action-fading *)')).toHaveAttribute("aria-disabled", "true");
  await page.mouse.click(...at);
  await page.keyboard.press(" ");
  await page.keyboard.press("Enter");
  // Reached by keyboard, the button owns Enter and Space.
  await page.keyboard.press("Tab");
  await button.focus();
  await page.keyboard.press("Enter");
  await page.keyboard.press(" ");
  // The page makes its requests of the engine one at a time, so a press it took would still be waiting behind the held
  // one: the count that says it took none is the one read after the next decision is there.
  await page.waitForFunction(() => !!(window as unknown as Observation).releasePass);
  await page.evaluate(() => (window as unknown as Observation).releasePass!());
  await expect(button).toBeEnabled({ timeout: 30_000 });
  await expect.poll(() => page.evaluate(() => (window as unknown as Observation).passPending)).toBe(0);
  expect(await viewerPasses(page)).toBe(1);
}

/** Visible controls, the log panel, the status row and line, and the hand cards that intersect either pass button; empty when nothing overlaps. */
async function overlapsWithPassButtons(page: Page, [primary, secondary]: [string, string], logLabel: string) {
  // PROBE_DROP (button | log | row | status | hand) removes one neighbour class from the probe, to show by a red run that
  // the per-class "seen" assertions below catch a selector that stops matching. Unset in every normal run.
  const drop = process.env.PROBE_DROP ?? "";
  // Hints add visible text without changing the action's accessible name.
  const controls = page.getByRole("button", { name: primary, exact: true })
    .or(page.getByRole("button", { name: secondary, exact: true }));
  return controls.evaluateAll((matches, { logLabel, drop }) => {
    const visible = (el: Element) => { const r = el.getBoundingClientRect(); const cs = getComputedStyle(el); return r.width > 0 && r.height > 0 && cs.visibility !== "hidden" && cs.display !== "none"; };
    const buttons = Array.from(document.querySelectorAll("button")).filter(visible);
    const passes = matches.filter(visible);
    const classes: Record<string, Element[]> = {
      button: drop === "button" ? [] : buttons,
      log: drop === "log" ? [] : Array.from(document.querySelectorAll(`aside[aria-label="${logLabel}"]`)).filter(visible),
      row: drop === "row" ? [] : Array.from(document.querySelectorAll('[data-testid="action-rail-status-row"]')).filter(visible),
      status: drop === "status" ? [] : Array.from(document.querySelectorAll('[data-testid="turn-status-line"]')).filter(visible),
      hand: drop === "hand" ? [] : Array.from(document.querySelectorAll("[data-hand-card]")).filter(visible),
    };
    const seen = Object.fromEntries(Object.entries(classes).map(([k, v]) => [k, v.length]));
    const others = Object.values(classes).flat();
    const found: string[] = [];
    for (const pass of passes) {
      const a = pass.getBoundingClientRect();
      for (const other of others) {
        if (other === pass || pass.contains(other) || other.contains(pass)) continue;
        const b = other.getBoundingClientRect();
        const w = Math.min(a.right, b.right) - Math.max(a.left, b.left);
        const h = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
        if (w > 1 && h > 1 && other.matches("[data-hand-card]")) {
          // The hand fan extends under the action rail by design (its bounding box, rotated cards included, is larger than the
          // card). It is an overlap only where the card is actually the top-most element over the pass button: a 7x7 grid of
          // points over the shared rectangle is hit-tested, and any point whose top-most element is this card (or inside it) fails.
          const left = Math.max(a.left, b.left), top0 = Math.max(a.top, b.top);
          let covered = false;
          for (let ix = 0; ix < 7 && !covered; ix++) for (let iy = 0; iy < 7 && !covered; iy++) {
            const top = document.elementFromPoint(left + ((ix + 0.5) / 7) * w, top0 + ((iy + 0.5) / 7) * h);
            if (top && (top === other || other.contains(top))) covered = true;
          }
          if (!covered) continue;
        }
        if (w > 1 && h > 1) found.push(`"${(pass.textContent ?? "").trim()}" overlaps "${(other.getAttribute("aria-label") ?? other.textContent ?? "").trim().slice(0, 40)}" by ${Math.round(w)}x${Math.round(h)}`);
      }
    }
    return { passCount: passes.length, found, seen };
  }, { logLabel, drop });
}

const noOverflow = (page: Page) =>
  page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1);

// Tablet portrait, tablet landscape and desktop. The browser job is close to its time limit, so this spec stays small:
// four locales at the narrowest width, German at the other two.
const VIEWPORTS = [
  { width: 768, height: 1024, locales: ["en", "de", "fr", "ja"], stack: true },
  { width: 1180, height: 820, locales: ["de"], stack: false },
  { width: 1440, height: 900, locales: ["de"], stack: false },
] as const;

test.describe("step names", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  // One case per destination, then a populated 4-seat board. The real engine moves a populated game on by itself from the
  // Upkeep and End windows, so the populated case uses a main phase, where it holds priority.
  for (const [phase, label, seats, populated] of [
    ["Upkeep", "Go to Draw", 2, false],
    ["PreCombatMain", "Go to Combat", 3, false],
    ["PostCombatMain", "Go to End Step", 2, false],
    ["End", "Go to Next Turn", 2, false],
    ["PreCombatMain", "Go to Combat", 4, true],
  ] as const) {
    test(`${phase}, ${seats} seats${populated ? ", populated hand and board" : ""}: names the step the engine publishes`, async ({ page }) => {
      await load(page, state(seats, phase, { populated }));
      await expect(page.getByRole("button", { name: label, exact: true })).toBeEnabled();
      await expect(page.getByRole("button", { name: "End turn", exact: true })).toBeEnabled();
      expect(await noOverflow(page)).toBe(true);
    });
  }

  // Display check after a real pass: the viewer presses the engine's own pass, the engine moves priority, and the projection
  // the viewer then receives disables Pass turn. Nothing here is a hand-written priority_passes value. This is NOT a guard
  // for the Space gate; that is guarded by the unit tests in useKeyboardShortcuts.enterAutoPass.test.tsx.
  for (const seats of [3]) {
    test(`after the viewer really passes (${seats} seats) nothing passes again before their next decision`, async ({ page }) => {
      await observeEngine(page);
      // Full Control: every window of the viewer's is theirs to decide, so no pass but the pressed one is sent for them.
      await load(page, state(seats, "PreCombatMain", { populated: true }), "en", true);
      await passAndPressAgain(page, "Go to Combat");
      await expect(page.getByRole("button", { name: "Go to Attackers", exact: true })).toBeEnabled();
      expect(await viewerPasses(page)).toBe(1);
      expect(await noOverflow(page)).toBe(true);
    });
  }
});

// Seat 1's turn. Full Control holds the viewer's window, so the labels are read at a real engine window that the engine
// itself says leads to another step (empty stack) or to a resolution (stack).
test.describe("another player's turn", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  for (const seats of [2, 4]) {
    test(`${seats} seats: the main button says Pass Priority, and passes it`, async ({ page }) => {
      await observeEngine(page);
      await load(page, state(seats, "PreCombatMain", { populated: true, active: 1 }), "en", true);
      const panel = page.locator("[data-action-button-panel]");
      await expect(panel.getByRole("button", { name: "Pass All", exact: true })).toBeEnabled();
      await expect(panel.getByRole("button", { name: "Go to Combat", exact: true })).toHaveCount(0);
      await passAndPressAgain(page, "Pass Priority");
      // The viewer's next window: the button takes a press again.
      await expect(panel.getByRole("button", { name: "Pass Priority", exact: true })).toBeEnabled();
      expect(await viewerPasses(page)).toBe(1);
    });
  }

  test("an armed pass reads Passing… over Stop passing, which stops it", async ({ page }) => {
    await load(page, {
      ...state(4, "PreCombatMain", { populated: true, active: 1 }),
      priority_player: 1, waiting_for: { type: "Priority", data: { player: 1 } },
      auto_pass: { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
    });
    const panel = page.locator("[data-action-button-panel]");
    await expect(panel.getByRole("status")).toHaveText("Passing…");
    await panel.getByRole("button", { name: "Stop passing", exact: true }).click();
    await expect(panel.getByRole("button", { name: "Waiting", exact: true })).toBeDisabled();
    await expect(panel.getByRole("button", { name: "Stop passing", exact: true })).toHaveCount(0);
  });
});

// With animation on, one set of buttons crossfades into the next, and nothing else on the screen moves for it.
test.describe("the change between button sets", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test("crossfades in place: the main button, the hand and the board stay where they are", async ({ page }) => {
    await load(page, state(4, "PreCombatMain", { populated: true, active: 1, stack: true }), "en", true, 1);
    const panel = page.locator("[data-action-button-panel]");
    const main = panel.getByRole("button", { name: "Pass Priority", exact: true });
    await expect(main).toBeEnabled();
    await page.waitForTimeout(1500);
    await page.evaluate(() => {
      const seen = window as unknown as { frames: { fading: number; main: string; rest: string }[]; recording: boolean };
      seen.frames = [];
      seen.recording = true;
      const at = (el: Element) => { const r = el.getBoundingClientRect(); return [r.x, r.y, r.width, r.height].map((n) => Math.round(n)).join(","); };
      const frame = () => {
        const place = document.querySelector("[data-corner-slot=main]");
        seen.frames.push({
          fading: document.querySelectorAll(".corner-action-fading").length,
          main: place ? at(place) : "none",
          rest: Array.from(document.querySelectorAll("[data-hand-card], [data-testid=player-area-0] [data-permanent-card]")).map(at).join(" "),
        });
        if (seen.recording) requestAnimationFrame(frame);
      };
      requestAnimationFrame(frame);
    });
    await main.click();
    await expect(panel.getByRole("button", { name: "Waiting", exact: true })).toBeDisabled();
    await expect(page.locator(".corner-action-fading")).toHaveCount(0);
    const frames = await page.evaluate(() => {
      const seen = window as unknown as { frames: { fading: number; main: string; rest: string }[]; recording: boolean };
      seen.recording = false;
      return seen.frames;
    });
    const change = frames.slice(0, frames.findLastIndex((frame) => frame.fading > 0) + 2);
    expect(Math.max(...frames.map((frame) => frame.fading))).toBe(1);
    expect([...new Set(change.map((frame) => frame.main))]).toHaveLength(1);
    expect([...new Set(change.map((frame) => frame.rest))]).toHaveLength(1);
  });

  // Mid-change the old words must be gone before the new ones show: two labels over each other read as broken
  // ("Go Waiting age"). Every frame of the change is read; no two different labels may overlap while both show.
  for (const { turn, active, stack, name } of [
    { turn: "another player's turn", active: 1, stack: true, name: /^Pass Priority$/ },
    { turn: "your own turn", active: 0, stack: false, name: /^Go to / },
  ]) {
    test(`on ${turn}, the words cross-fade and never leave a button blank`, async ({ page }) => {
      // Four times slower, so the 160ms change spans enough frames to see its middle.
      await load(page, state(4, "PreCombatMain", { populated: true, active, stack }), "en", true, 4);
      const panel = page.locator("[data-action-button-panel]");
      const main = panel.getByRole("button", { name }).first();
      await expect(main).toBeEnabled();
      await page.waitForTimeout(1500);
      await page.evaluate(() => {
        const seen = window as unknown as { overlaps: string[]; frames: number; recording: boolean };
        Object.assign(seen, { overlaps: [], frames: 0, recording: true });
        const root = document.querySelector("[data-action-button-panel]")!;
        // What the eye gets: the label's own opacity times every ancestor's, animations included.
        const shown = (el: Element) => {
          let opacity = 1;
          for (let at: Element | null = el; at && at !== root.parentElement; at = at.parentElement) opacity *= Number(getComputedStyle(at).opacity);
          return opacity;
        };
        const frame = () => {
          seen.frames++;
          const labels = Array.from(root.querySelectorAll("[data-corner-label]"), (el) => ({ text: el.textContent ?? "", box: el.getBoundingClientRect(), opacity: shown(el) }))
            .filter((label) => label.text && label.box.width && label.opacity > 0.2);
          for (const slot of Array.from(root.querySelectorAll<HTMLElement>("[data-corner-slot]"))) {
            // A button that is fading in or out has nothing to say yet, or any more.
            if (slot.closest(".corner-action-fading") || shown(slot) < 0.99) continue;
            const box = slot.getBoundingClientRect();
            const here = new Set(labels.filter((label) => {
              const x = label.box.left + label.box.width / 2, y = label.box.top + label.box.height / 2;
              return x > box.left && x < box.right && y > box.top && y < box.bottom;
            }).map((label) => label.text));
            if (box.width && (here.size === 0 || here.size > 2)) seen.overlaps.push(`${slot.dataset.cornerSlot}: ${[...here].join(" + ") || "blank"}`);
          }
          if (seen.recording) requestAnimationFrame(frame);
        };
        requestAnimationFrame(frame);
      });
      await main.click();
      // The change runs (its fading layer appears) and ends.
      await expect(page.locator(".corner-action-fading")).not.toHaveCount(0);
      await expect(page.locator(".corner-action-fading")).toHaveCount(0);
      const { overlaps, frames } = await page.evaluate(() => {
        const seen = window as unknown as { overlaps: string[]; frames: number; recording: boolean };
        seen.recording = false;
        return { overlaps: seen.overlaps, frames: seen.frames };
      });
      // Premise: the change was watched over many frames.
      expect(frames).toBeGreaterThan(20);
      expect(overlaps).toEqual([]);
    });
  }

  const attackerPrompt = () => ({
    ...state(2, "DeclareAttackers", { populated: true, active: 0 }),
    waiting_for: { type: "DeclareAttackers", data: { player: 0, valid_attacker_ids: [101], valid_attack_targets: [{ type: "Player", data: 1 }] } },
    priority_passing_modes: { 0: "FullControl" },
  });

  const offerState = (count = 6) => {
    const base = state(4, "PreCombatMain", { populated: true, active: 1, stack: true });
    // Printed Calming and Convulsing Licids, all payable from the pool (CR 116.2c).
    const kinds: CardName[] = count === 6
      ? ["calming licid", "calming licid", "calming licid", "convulsing licid", "convulsing licid", "convulsing licid"]
      : Array.from({ length: count }, (_, i) => i % 2 === 0 ? "calming licid" : "convulsing licid");
    const pieces = kinds.map((kind, i) => {
      const card = database[kind];
      const { modifications, endCost } = licidParts(card);
      const enchant = modifications.find((m): m is { keyword?: unknown } => typeof m === "object" && m !== null && "type" in m && m.type === "AddKeyword");
      const hostId = 110 + i;
      const licidId = 120 + i;
      const host = { ...object("grizzly bears", hostId, 1, "Battlefield"), attachments: [licidId] };
      // The Licid resolved its printed animation: an Aura enchantment attached to its host.
      const licid = {
        ...object(kind, licidId, 0, "Battlefield"),
        card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
        attached_to: { type: "Object", data: hostId },
        keywords: enchant?.keyword ? [enchant.keyword] : [],
        timestamp: 2 + i,
      };
      const tce = {
        id: i + 1, source_id: licidId, controller: 0, timestamp: licid.timestamp,
        duration: "Permanent", affected: { type: "SpecificObject", id: licidId },
        modifications, source_name: card.name,
        end_permission: { group: i + 1, cost: endCost },
      };
      return { host, licid, tce, color: endCost.shards[0] };
    });
    return {
      ...base,
      // The printed Licid abilities carry entry onsets; say so, or the restore refuses the state as written by an older engine.
      ability_onset_record: "Recorded",
      objects: { ...base.objects, ...Object.fromEntries(pieces.flatMap(({ host, licid }) => [[host.id, host], [licid.id, licid]])) },
      battlefield: [...base.battlefield, ...pieces.flatMap(({ host, licid }) => [host.id, licid.id])],
      players: base.players.map((player: Record<string, unknown>, seat: number) => seat === 0 ? {
        ...player,
        mana_pool: { mana: pieces.map(({ color }, i) => ({ color, source_id: 0, pip_id: i + 1, snow: false, restrictions: [] })) },
      } : player),
      transient_continuous_effects: pieces.map(({ tce }) => tce),
      next_continuous_effect_id: pieces.length + 1,
      next_end_effect_group_id: pieces.length + 1,
    };
  };

  /**
   * Holds the panel's running change at `at` of its length (almost still), so the next press lands in the half a test
   * names however slow the runner is. Returns how many animations it holds: none means no change was running.
   */
  const holdChange = (page: Page, at: number) => page.evaluate((at) => {
    const running = document.querySelector("[data-action-button-panel]")!.getAnimations({ subtree: true })
      .filter((animation) => animation.playState === "running");
    for (const animation of running) {
      animation.currentTime = Number(animation.effect!.getComputedTiming().duration) * at;
      animation.playbackRate = 0.001;
    }
    return running.length;
  }, at);
  const releaseChange = (page: Page) => page.evaluate(() => {
    for (const animation of document.querySelector("[data-action-button-panel]")!.getAnimations({ subtree: true })) animation.playbackRate = 1;
  });

  // Selecting a creature changes the panel; clicking it again in the middle of that change must not stack a second
  // picture on the same place. Every frame is read until the fading layer is gone.
  for (const { half, at } of [{ half: "first", at: 0.25 }, { half: "second", at: 0.75 }]) {
    test(`interrupting a crossfade in the ${half} half keeps one picture per place and a word on every button`, async ({ page }) => {
      await load(page, attackerPrompt(), "en", false, 4);
      const panel = page.locator("[data-action-button-panel]");
      const bears = page.locator('[data-permanent-card="101"]');
      await expect(panel.getByRole("button", { name: "Attack with None", exact: true })).toBeEnabled();
      await page.waitForTimeout(1500);
      await page.evaluate(() => {
        const seen = window as unknown as { overlaps: string[]; doubles: string[]; frames: number; recording: boolean };
        Object.assign(seen, { overlaps: [], doubles: [], frames: 0, recording: true });
        const root = document.querySelector("[data-action-button-panel]")!;
        // What the eye gets: the label's own opacity times every ancestor's, animations included.
        const shown = (el: Element) => {
          let opacity = 1;
          for (let at: Element | null = el; at && at !== root.parentElement; at = at.parentElement) opacity *= Number(getComputedStyle(at).opacity);
          return opacity;
        };
        const frame = () => {
          seen.frames++;
          const labels = Array.from(root.querySelectorAll("[data-corner-label]"), (el) => ({ text: el.textContent ?? "", box: el.getBoundingClientRect(), opacity: shown(el) }))
            .filter((label) => label.text && label.box.width && label.opacity > 0.2);
          for (const slot of Array.from(root.querySelectorAll<HTMLElement>("[data-corner-slot]"))) {
            // A button that is fading in or out has nothing to say yet, or any more.
            if (slot.closest(".corner-action-fading") || shown(slot) < 0.99) continue;
            const box = slot.getBoundingClientRect();
            const here = new Set(labels.filter((label) => {
              const x = label.box.left + label.box.width / 2, y = label.box.top + label.box.height / 2;
              return x > box.left && x < box.right && y > box.top && y < box.bottom;
            }).map((label) => label.text));
            if (box.width && (here.size === 0 || here.size > 2)) seen.overlaps.push(`${slot.dataset.cornerSlot}: ${[...here].join(" + ") || "blank"}`);
          }
          const slots = Array.from(root.querySelectorAll<HTMLElement>("[data-corner-slot]"), (el) => ({ slot: el.dataset.cornerSlot!, box: el.getBoundingClientRect() }));
          const counts = new Map<string, number>();
          for (const picture of Array.from(root.querySelectorAll(".corner-action-fading > *"))) {
            const box = picture.getBoundingClientRect();
            let best = "", bestArea = 0;
            for (const slot of slots) {
              const w = Math.min(box.right, slot.box.right) - Math.max(box.left, slot.box.left);
              const h = Math.min(box.bottom, slot.box.bottom) - Math.max(box.top, slot.box.top);
              const area = Math.max(0, w) * Math.max(0, h);
              if (area > bestArea) { bestArea = area; best = slot.slot; }
            }
            if (!best) continue;
            const count = (counts.get(best) ?? 0) + 1;
            counts.set(best, count);
            if (count > 1) seen.doubles.push(`${best} has ${count} fading pictures`);
          }
          if (seen.recording) requestAnimationFrame(frame);
        };
        requestAnimationFrame(frame);
      });
      await bears.click();
      await expect(panel.getByRole("button", { name: "Confirm Attackers (1)", exact: true })).toBeVisible();
      expect(await holdChange(page, at), "the first change is still running when the second begins").toBeGreaterThan(0);
      await bears.click();
      await expect(panel.getByRole("button", { name: "Attack with None", exact: true })).toBeVisible();
      await releaseChange(page);
      await expect(page.locator(".corner-action-fading")).toHaveCount(0);
      const { overlaps, doubles, frames } = await page.evaluate(() => {
        const seen = window as unknown as { overlaps: string[]; doubles: string[]; frames: number; recording: boolean };
        seen.recording = false;
        return { overlaps: seen.overlaps, doubles: seen.doubles, frames: seen.frames };
      });
      expect(frames).toBeGreaterThan(20);
      expect(overlaps).toEqual([]);
      expect(doubles).toEqual([]);
    });
  }

  test("a press while the new words are still hidden is dropped, and one after the half acts", async ({ page }) => {
    await observeEngine(page);
    await load(page, attackerPrompt(), "en", false, 4);
    const panel = page.locator("[data-action-button-panel]");
    const bears = page.locator('[data-permanent-card="101"]');
    await expect(panel.getByRole("button", { name: "Attack with None", exact: true })).toBeEnabled();
    await page.waitForTimeout(1500);
    await bears.click();
    const confirm = panel.getByRole("button", { name: "Confirm Attackers (1)", exact: true });
    await expect(confirm).toBeVisible();
    expect(await holdChange(page, 0.25)).toBeGreaterThan(0);
    const box = (await confirm.boundingBox())!;
    const x = box.x + box.width / 2, y = box.y + box.height / 2;
    await page.mouse.click(x, y);
    await page.waitForTimeout(300);
    expect(await page.evaluate(() => (window as unknown as Observation).passCompleted.includes("DeclareAttackers"))).toBe(false);
    expect(await holdChange(page, 0.75)).toBeGreaterThan(0);
    await page.mouse.click(x, y);
    await releaseChange(page);
    await expect.poll(() => page.evaluate(() => (window as unknown as Observation).passCompleted.includes("DeclareAttackers"))).toBe(true);
  });

  test("a double click on Attack with None only arms it, and the next click of the same run declares no attackers", async ({ page }) => {
    await observeEngine(page);
    await load(page, attackerPrompt(), "en", false, 1);
    const panel = page.locator("[data-action-button-panel]");
    const none = panel.getByRole("button", { name: "Attack with None", exact: true });
    await expect(none).toBeEnabled();
    await page.waitForTimeout(1500);
    const declared = () => page.evaluate(() => (window as unknown as Observation).passCompleted.includes("DeclareAttackers"));
    const box = (await none.boundingBox())!;
    await page.mouse.dblclick(box.x + box.width / 2, box.y + box.height / 2);
    // The confirmation's words show in the second half of the 160 ms crossfade; it stays armed for 1,200 ms.
    await page.waitForTimeout(250);
    await expect(panel.getByRole("button", { name: "Tap Again: Attack with None", exact: true })).toBeVisible({ timeout: 500 });
    expect(await declared()).toBe(false);
    await page.mouse.down({ clickCount: 3 });
    await page.mouse.up({ clickCount: 3 });
    await expect.poll(declared).toBe(true);
  });

  const watchLabels = (page: Page) => page.evaluate(() => {
    const seen = window as unknown as { labelOverlaps: string[]; labelFrames: number; recording: boolean };
    Object.assign(seen, { labelOverlaps: [], labelFrames: 0, recording: true });
    const root = document.querySelector("[data-action-button-panel]")!;
    const shown = (el: Element) => {
      let opacity = 1;
      for (let at: Element | null = el; at && at !== root.parentElement; at = at.parentElement) opacity *= Number(getComputedStyle(at).opacity);
      return opacity;
    };
    const frame = () => {
      seen.labelFrames++;
      const labels = Array.from(root.querySelectorAll("[data-corner-label]"), (el) => ({
        text: el.textContent ?? "", box: el.getBoundingClientRect(), opacity: shown(el),
      })).filter((label) => label.text && label.box.width && label.opacity > 0.2);
      for (const slot of Array.from(root.querySelectorAll<HTMLElement>("[data-corner-slot]"))) {
        // A button that is fading in or out has nothing to say yet, or any more.
        if (slot.closest(".corner-action-fading") || shown(slot) < 0.99) continue;
        const box = slot.getBoundingClientRect();
        const here = new Set(labels.filter((label) => {
          const x = label.box.left + label.box.width / 2, y = label.box.top + label.box.height / 2;
          return x > box.left && x < box.right && y > box.top && y < box.bottom;
        }).map((label) => label.text));
        if (box.width && (here.size === 0 || here.size > 2)) seen.labelOverlaps.push(`${slot.dataset.cornerSlot}: ${[...here].join(" + ") || "blank"}`);
      }
      if (seen.recording) requestAnimationFrame(frame);
    };
    requestAnimationFrame(frame);
  });
  const stopWatchingLabels = (page: Page) => page.evaluate(() => {
    const seen = window as unknown as { labelOverlaps: string[]; labelFrames: number; recording: boolean };
    seen.recording = false;
    return { overlaps: seen.labelOverlaps, frames: seen.labelFrames };
  });

  // Resolve all and Resolving Stack... are one control: the change never leaves it blank, and a press in the
  // first half waits for the incoming words.
  for (const direction of ["resolveAll", "resolvingStack"] as const) {
    test(`Resolve all and Resolving Stack... swap in one place (${direction} first)`, async ({ page }) => {
      await observeEngine(page);
      // The engine's own save of a four-seat game with Lightning Bolt being cast; its target is chosen below, and the
      // printed spell then stays on the stack, because Full Control holds the viewer's priority.
      await load(page, BOLT_SAVE, "en", true, 4, phoneCards);
      const panel = page.locator("[data-action-button-panel]");
      const resolveAll = panel.getByRole("button", { name: "Resolve all", exact: true });
      const resolvingStack = panel.getByRole("button", { name: "Resolving Stack...", exact: true });
      await expect.poll(() => page.evaluate(() => {
        const seen = window as unknown as Observation;
        return seen.passPending === 0 && seen.passCompleted.includes("SetPriorityPassingMode");
      })).toBe(true);
      await page.getByTestId("opponent-seat-header-1").locator("button[data-hud-target]").click();
      await expect(resolveAll).toBeEnabled();
      await page.waitForTimeout(1500);
      if (direction === "resolvingStack") {
        // Start from a settled Resolving Stack... beside Resolve and End turn.
        await resolveAll.click();
        await expect(resolvingStack).toBeVisible();
        await expect(page.locator(".corner-action-fading")).toHaveCount(0);
        await expect.poll(() => page.evaluate(() => (window as unknown as Observation).passCompleted.filter((action) => action === "BeginResolveAll").length)).toBe(1);
      }
      await watchLabels(page);
      const from = direction === "resolveAll" ? resolveAll : resolvingStack;
      await from.click();
      const incoming = direction === "resolveAll" ? resolvingStack : resolveAll;
      await expect(incoming).toBeVisible();
      expect(await holdChange(page, 0.25)).toBeGreaterThan(0);
      const box = (await incoming.boundingBox())!;
      const x = box.x + box.width / 2, y = box.y + box.height / 2;
      const action = direction === "resolveAll" ? "CancelAutoPass" : "BeginResolveAll";
      const completed = () => page.evaluate((name) => (window as unknown as Observation).passCompleted.filter((entry) => entry === name).length, action);
      const before = await completed();
      await page.mouse.click(x, y);
      await page.waitForTimeout(300);
      expect(await completed()).toBe(before);
      expect(await holdChange(page, 0.75)).toBeGreaterThan(0);
      await page.mouse.click(x, y);
      await expect.poll(completed).toBe(before + 1);
      await releaseChange(page);
      await expect(page.locator(".corner-action-fading")).toHaveCount(0);
      const { overlaps, frames } = await stopWatchingLabels(page);
      expect(frames).toBeGreaterThan(20);
      expect(overlaps).toEqual([]);
    });
  }

  test("a paid offer's fading picture stays in the scrolled list and moves with its scroll", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 600 });
    await load(page, offerState(), "en", true, 4);
    const panel = page.locator("[data-action-button-panel]");
    const offers = page.locator(".corner-action-offers");
    await expect(offers.locator("button")).toHaveCount(6);
    await expect(panel.getByRole("button", { name: "Pass Priority", exact: true })).toBeEnabled();
    await page.waitForTimeout(1500);
    expect(await offers.evaluate((el) => el.scrollHeight > el.clientHeight + 1)).toBe(true);
    const labels = await offers.locator("button").evaluateAll((buttons) => buttons.map((button) => (button.querySelector("[data-corner-label]")?.textContent ?? "").trim()));
    const rowStep = await offers.evaluate((el) => {
      const buttons = Array.from(el.querySelectorAll("button"));
      return buttons[1].getBoundingClientRect().top - buttons[0].getBoundingClientRect().top;
    });
    expect(rowStep).toBeGreaterThan(0);
    const listBox = (await offers.boundingBox())!;
    const paidBox = (await offers.locator("button").nth(1).boundingBox())!;
    expect(paidBox.y).toBeGreaterThanOrEqual(listBox.y - 1);
    expect(paidBox.y + paidBox.height).toBeLessThanOrEqual(listBox.y + listBox.height + 1);
    await offers.locator("button").nth(1).click();
    await expect(offers.locator("button")).toHaveCount(5);
    await expect(page.locator(".corner-action-fading")).not.toHaveCount(0);
    expect(await holdChange(page, 0.5)).toBeGreaterThan(0);
    const before = await page.evaluate(({ labels }) => {
      const list = document.querySelector(".corner-action-offers") as HTMLElement;
      const boxOf = (el: Element) => { const r = el.getBoundingClientRect(); return { left: r.left, top: r.top, right: r.right, bottom: r.bottom }; };
      const inside = (box: { left: number; top: number; right: number; bottom: number }) => {
        const listRect = list.getBoundingClientRect();
        return box.left >= listRect.left - 1.5 && box.right <= listRect.right + 1.5 && box.top >= listRect.top - 1.5 && box.bottom <= listRect.bottom + 1.5;
      };
      const pictures = Array.from(document.querySelectorAll(".corner-action-fading > *")).filter((picture) => {
        const text = (picture.querySelector("[data-corner-label]")?.textContent ?? picture.textContent ?? "").trim();
        return labels.some((label) => label.length > 0 && (text.includes(label) || label.includes(text)));
      });
      for (const picture of pictures) picture.setAttribute("data-f3-target", "");
      return {
        scrollTop: list.scrollTop,
        pictures: pictures.map((picture) => {
          const box = boxOf(picture);
          return { text: (picture.querySelector("[data-corner-label]")?.textContent ?? "").trim(), box, inside: inside(box) };
        }),
      };
    }, { labels });
    // Half a row: far enough to see the picture move, short of carrying it past the list's top edge.
    // The list snaps to whole rows; the half-row scroll needs snapping off to stay where it is put.
    await offers.evaluate((el, step) => { el.style.scrollSnapType = "none"; el.scrollTop = el.scrollTop + step; }, Math.floor(rowStep / 2));
    await page.waitForTimeout(50);
    const after = await page.evaluate(() => {
      const list = document.querySelector(".corner-action-offers") as HTMLElement;
      const boxOf = (el: Element) => { const r = el.getBoundingClientRect(); return { left: r.left, top: r.top, right: r.right, bottom: r.bottom }; };
      const listRect = list.getBoundingClientRect();
      return {
        scrollTop: list.scrollTop,
        pictures: Array.from(document.querySelectorAll(".corner-action-fading > *[data-f3-target]")).map((picture) => {
          const box = boxOf(picture);
          return {
            text: (picture.querySelector("[data-corner-label]")?.textContent ?? "").trim(),
            box,
            inside: box.left >= listRect.left - 1.5 && box.right <= listRect.right + 1.5 && box.top >= listRect.top - 1.5 && box.bottom <= listRect.bottom + 1.5,
          };
        }),
      };
    });
    await releaseChange(page);
    await expect(page.locator(".corner-action-fading")).toHaveCount(0);
    expect(before.pictures.length).toBeGreaterThan(0);
    expect(before.pictures.length).toBe(after.pictures.length);
    const delta = after.scrollTop - before.scrollTop;
    expect(delta).toBeGreaterThan(0);
    for (const [index, picture] of before.pictures.entries()) {
      const moved = after.pictures[index];
      expect(moved.text).toBe(picture.text);
      expect(picture.inside, `${picture.text} before scrolling`).toBe(true);
      expect(moved.inside, `${moved.text} after scrolling`).toBe(true);
      expect(Math.abs((moved.box.top - picture.box.top) + delta), `${picture.text} moved with the scroll`).toBeLessThanOrEqual(1.5);
    }
  });

  test("turning motion off during a held fade removes the fading layer, shows the current label and accepts a press", async ({ page }) => {
    await observeEngine(page);
    await load(page, attackerPrompt(), "en", false, 4);
    const panel = page.locator("[data-action-button-panel]");
    const bears = page.locator('[data-permanent-card="101"]');
    await expect(panel.getByRole("button", { name: "Attack with None", exact: true })).toBeEnabled();
    await page.waitForTimeout(1500);
    await bears.click();
    const confirm = panel.getByRole("button", { name: "Confirm Attackers (1)", exact: true });
    await expect(confirm).toBeVisible();
    expect(await holdChange(page, 0.25)).toBeGreaterThan(0);
    expect(await page.locator(".corner-action-fading").count()).toBeGreaterThan(0);
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    const settings = page.getByRole("dialog", { name: "Settings", exact: true });
    await settings.getByRole("button", { name: "Pacing", exact: true }).click();
    const speed = settings.getByRole("slider", { name: "Animation Speed", exact: true });
    await speed.focus();
    await speed.press("End");
    await expect(page.locator(".corner-action-fading")).toHaveCount(0);
    const opacity = await confirm.evaluate((button) => {
      const root = button.closest("[data-action-button-panel]")!;
      const label = button.querySelector("[data-corner-label]")!;
      let value = 1;
      for (let at: Element | null = label; at && at !== root.parentElement; at = at.parentElement) value *= Number(getComputedStyle(at).opacity);
      return value;
    });
    expect(opacity).toBe(1);
    await settings.getByRole("button", { name: "Close Settings", exact: true }).click();
    await expect(settings).toHaveCount(0);
    const box = (await confirm.boundingBox())!;
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
    await expect.poll(() => page.evaluate(() => (window as unknown as Observation).passCompleted.includes("DeclareAttackers"))).toBe(true);
  });

  test("fading offer pictures stay inside a scrolled offers list and hidden rows do not appear", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 600 });
    await load(page, offerState(), "en", true, 4);
    const panel = page.locator("[data-action-button-panel]");
    const offers = page.locator(".corner-action-offers");
    await expect(offers.locator("button")).toHaveCount(6);
    await expect(panel.getByRole("button", { name: "Pass Priority", exact: true })).toBeEnabled();
    await page.waitForTimeout(1500);
    expect(await offers.evaluate((el) => el.scrollHeight > el.clientHeight + 1)).toBe(true);
    await offers.evaluate((el) => { el.scrollTop = el.scrollHeight; });
    await expect.poll(() => offers.evaluate((el) => el.scrollTop)).toBeGreaterThan(0);
    const listBox = (await offers.boundingBox())!;
    const labels = await offers.locator("button").evaluateAll((buttons) => buttons.map((button) => (button.querySelector("[data-corner-label]")?.textContent ?? "").trim()));
    const boxes = await offers.locator("button").evaluateAll((buttons) => buttons.map((button) => {
      const r = button.getBoundingClientRect();
      return { top: r.top, bottom: r.bottom };
    }));
    const hidden = labels.filter((_, i) => boxes[i].bottom <= listBox.y + 1 || boxes[i].top >= listBox.y + listBox.height - 1);
    expect(hidden.length).toBeGreaterThan(0);
    await page.evaluate(({ labels, hidden, clip }) => {
      const seen = window as unknown as { frames: number; fading: number; offer: number; outside: string[]; hidden: string[]; recording: boolean };
      Object.assign(seen, { frames: 0, fading: 0, offer: 0, outside: [], hidden: [], recording: true });
      const frame = () => {
        seen.frames++;
        const pictures = Array.from(document.querySelectorAll(".corner-action-fading > *"));
        if (pictures.length) seen.fading++;
        for (const picture of pictures) {
          const text = (picture.querySelector("[data-corner-label]")?.textContent ?? picture.textContent ?? "").trim();
          const isOffer = labels.some((label) => label.length > 0 && (text.includes(label) || label.includes(text)));
          if (!isOffer) continue;
          seen.offer++;
          if (hidden.some((label) => label.length > 0 && (text.includes(label) || label.includes(text)))) seen.hidden.push(text);
          const box = picture.getBoundingClientRect();
          if (box.left < clip.left - 1.5 || box.right > clip.right + 1.5 || box.top < clip.top - 1.5 || box.bottom > clip.bottom + 1.5) {
            seen.outside.push(`${text} ${Math.round(box.left)},${Math.round(box.top)} ${Math.round(box.width)}x${Math.round(box.height)}`);
          }
        }
        if (seen.recording) requestAnimationFrame(frame);
      };
      requestAnimationFrame(frame);
    }, { labels, hidden, clip: { left: listBox.x, top: listBox.y, right: listBox.x + listBox.width, bottom: listBox.y + listBox.height } });
    await panel.getByRole("button", { name: "Pass Priority", exact: true }).click();
    await expect(page.locator(".corner-action-fading")).not.toHaveCount(0);
    await expect(page.locator(".corner-action-fading")).toHaveCount(0);
    const { frames, fading, offer, outside, hidden: hiddenSeen } = await page.evaluate(() => {
      const seen = window as unknown as { frames: number; fading: number; offer: number; outside: string[]; hidden: string[]; recording: boolean };
      seen.recording = false;
      return { frames: seen.frames, fading: seen.fading, offer: seen.offer, outside: seen.outside, hidden: seen.hidden };
    });
    expect(frames).toBeGreaterThan(20);
    expect(fading, "the offers fade when priority passes").toBeGreaterThan(0);
    expect(offer, "offer pictures were recorded").toBeGreaterThan(0);
    expect(outside).toEqual([]);
    expect(hiddenSeen).toEqual([]);
  });

  test("paying the last offer of a short list fades its picture without a scrollbar", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await load(page, offerState(3), "en", true, 4);
    const panel = page.locator("[data-action-button-panel]");
    const offers = page.locator(".corner-action-offers");
    await expect(offers.locator("button")).toHaveCount(3);
    await expect(panel.getByRole("button", { name: "Pass Priority", exact: true })).toBeEnabled();
    await page.waitForTimeout(1500);
    const paid = offers.locator("button").nth(2);
    const paidText = (await paid.locator("[data-corner-label]").textContent() ?? "").trim();
    await paid.click();
    await expect(offers.locator("button")).toHaveCount(2);
    await expect(page.locator(".corner-action-fading")).not.toHaveCount(0);
    // First half of the fade: the leaving picture still shows (it is gone by 0.5).
    expect(await holdChange(page, 0.25)).toBeGreaterThan(0);
    expect(await offers.evaluate((el) => el.scrollHeight <= el.clientHeight + 1)).toBe(true);
    const measured = await page.evaluate((paidText) => {
      const root = document.querySelector("[data-action-button-panel]")!;
      const shown = (el: Element) => {
        let product = 1;
        for (let at: Element | null = el; at && at !== root.parentElement; at = at.parentElement) product *= Number(getComputedStyle(at).opacity);
        return product;
      };
      const pictures = Array.from(document.querySelectorAll(".corner-action-fading > *")).filter((picture) =>
        (picture.querySelector("[data-corner-label]")?.textContent ?? picture.textContent ?? "").trim() === paidText);
      return pictures.map((picture) => {
        const box = picture.getBoundingClientRect();
        return { width: box.width, height: box.height, inList: picture.closest(".corner-action-offers") !== null, opacity: shown(picture.querySelector("[data-corner-label]") ?? picture) };
      });
    }, paidText);
    expect(measured.length).toBe(1);
    // The list no longer holds that row, so its picture fades over the panel rather than inside the shrinking list.
    expect(measured[0].inList).toBe(false);
    expect(measured[0].width).toBeGreaterThan(0);
    expect(measured[0].height).toBeGreaterThan(0);
    expect(measured[0].opacity).toBeGreaterThan(0);
    await releaseChange(page);
    await expect(page.locator(".corner-action-fading")).toHaveCount(0);
  });

  test("paying the bottom offer of a list that still scrolls: its picture follows the list or goes when the list scrolls", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 600 });
    await load(page, offerState(), "en", true, 4);
    const panel = page.locator("[data-action-button-panel]");
    const offers = page.locator(".corner-action-offers");
    await expect(offers.locator("button")).toHaveCount(6);
    await expect(panel.getByRole("button", { name: "Pass Priority", exact: true })).toBeEnabled();
    await page.waitForTimeout(1500);
    await offers.evaluate((el) => { el.scrollTop = el.scrollHeight; });
    await expect.poll(() => offers.evaluate((el) => el.scrollTop)).toBeGreaterThan(0);
    const paid = offers.locator("button").nth(5);
    const paidText = (await paid.locator("[data-corner-label]").textContent() ?? "").trim();
    await paid.click();
    await expect(offers.locator("button")).toHaveCount(5);
    expect(await offers.evaluate((el) => el.scrollHeight > el.clientHeight + 1)).toBe(true);
    expect(await holdChange(page, 0.25)).toBeGreaterThan(0);
    const readPictures = () => page.evaluate((paidText) => {
      const list = document.querySelector(".corner-action-offers") as HTMLElement;
      const rect = list.getBoundingClientRect();
      return {
        scrollTop: list.scrollTop,
        pictures: Array.from(document.querySelectorAll(".corner-action-fading > *"))
          .filter((picture) => (picture.querySelector("[data-corner-label]")?.textContent ?? "").trim() === paidText)
          .map((picture) => {
            const box = picture.getBoundingClientRect();
            return { top: box.top, inside: box.left >= rect.left - 1.5 && box.right <= rect.right + 1.5 && box.top >= rect.top - 1.5 && box.bottom <= rect.bottom + 1.5 };
          }),
      };
    }, paidText);
    const before = await readPictures();
    // Premise: the paid offer's picture is showing, at its old place.
    expect(before.pictures.length).toBeGreaterThan(0);
    await offers.evaluate((el, step) => { el.style.scrollSnapType = "none"; el.scrollTop -= step; }, 20);
    await page.waitForTimeout(80);
    const after = await readPictures();
    const delta = after.scrollTop - before.scrollTop;
    expect(delta).not.toBe(0);
    // Either it has gone, or it moved with its list and is still clipped to it: never left over another row.
    for (const [index, moved] of after.pictures.entries()) {
      expect(moved.inside).toBe(true);
      expect(Math.abs((moved.top - before.pictures[index].top) + delta)).toBeLessThanOrEqual(1.5);
    }
    await releaseChange(page);
    await expect(page.locator(".corner-action-fading")).toHaveCount(0);
  });

  test("a press over the fading picture of a paid offer is dropped, and one after it has gone pays the offer shown", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 600 });
    await load(page, offerState(), "en", true, 4);
    const panel = page.locator("[data-action-button-panel]");
    const offers = page.locator(".corner-action-offers");
    await expect(offers.locator("button")).toHaveCount(6);
    await expect(panel.getByRole("button", { name: "Pass Priority", exact: true })).toBeEnabled();
    await page.waitForTimeout(1500);
    // Third row (a Calming Licid) paid: the first Convulsing Licid slides up into its place.
    await offers.locator("button").nth(2).click();
    await expect(offers.locator("button")).toHaveCount(5);
    expect(await holdChange(page, 0.25)).toBeGreaterThan(0);
    const point = await page.evaluate(() => {
      const picture = document.querySelector(".corner-action-fading > *") as HTMLElement;
      const box = picture.getBoundingClientRect();
      return { x: box.left + box.width / 2, y: box.bottom - 4 };
    });
    // Premise: an offer is under that point, showing its own words at full strength.
    expect(await page.evaluate(({ x, y }) => document.elementFromPoint(x, y)?.closest(".corner-action-offers button") !== null, point)).toBe(true);
    await page.mouse.click(point.x, point.y);
    await page.waitForTimeout(300);
    await expect(offers.locator("button")).toHaveCount(5);
    expect(await holdChange(page, 0.75)).toBeGreaterThan(0);
    await page.mouse.click(point.x, point.y);
    await expect(offers.locator("button")).toHaveCount(4);
    await releaseChange(page);
  });

  test("turning on reduced motion during a held fade shows the new label at once and accepts a press", async ({ page }) => {
    await observeEngine(page);
    await load(page, attackerPrompt(), "en", false, 4);
    const panel = page.locator("[data-action-button-panel]");
    const bears = page.locator('[data-permanent-card="101"]');
    await expect(panel.getByRole("button", { name: "Attack with None", exact: true })).toBeEnabled();
    await page.waitForTimeout(1500);
    await bears.click();
    const confirm = panel.getByRole("button", { name: "Confirm Attackers (1)", exact: true });
    await expect(confirm).toBeVisible();
    expect(await holdChange(page, 0.25)).toBeGreaterThan(0);
    expect(await page.locator(".corner-action-fading").count()).toBeGreaterThan(0);
    await page.emulateMedia({ reducedMotion: "reduce" });
    await expect(page.locator(".corner-action-fading")).toHaveCount(0);
    const opacity = await confirm.evaluate((button) => {
      const root = button.closest("[data-action-button-panel]")!;
      const label = button.querySelector("[data-corner-label]")!;
      let value = 1;
      for (let at: Element | null = label; at && at !== root.parentElement; at = at.parentElement) value *= Number(getComputedStyle(at).opacity);
      return value;
    });
    expect(opacity).toBe(1);
    const box = (await confirm.boundingBox())!;
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
    await expect.poll(() => page.evaluate(() => (window as unknown as Observation).passCompleted.includes("DeclareAttackers"))).toBe(true);
  });
});

// Every language's words in the real buttons at main's corner sizes, with a mouse and on touch: each label takes two
// lines at most, neither row grows, the End turn arrow stays with its last word, and a label stays inside its button.
// The buttons are rendered in each language; only the main label and Stop passing are swapped as plain text.
for (const [width, height, touch] of [[1024, 768, false], [820, 1180, true]] as const) {
  test.describe(`every language in the corner buttons, ${width}x${height}`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch, isMobile: touch });

    for (const language of ["en", "de", "es", "fr", "it", "ja", "pl", "pt", "zh"]) {
      test(`${language}: no label needs a third line`, async ({ page }) => {
        const { advance, actionButton } = game(language);
        await load(page, state(4, "PreCombatMain", { populated: true, active: 1, stack: true }), language, true);
        const panel = page.locator("[data-action-button-panel]");
        await expect(panel.getByRole("button", { name: advance.passPriority, exact: true })).toBeEnabled();
        await expect(panel.getByRole("button", { name: actionButton.passAll, exact: true })).toBeEnabled();
        await expect(panel.getByRole("button", { name: actionButton.resolveAll, exact: true })).toBeEnabled();
        const mainLabels = [advance.passPriority, advance.toNextTurn, actionButton.resolve, ...Object.values<string>(advance.goTo)];
        const problems = await panel.evaluate(async (panelRoot, { mainLabels, stopPassing, endTurn }) => {
          const root = panelRoot as HTMLElement;
          // Swapped outside React, a label is fitted a frame later (the fit's ResizeObserver); in the app React refits it in the same commit.
          const frames = () => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
          const main = root.querySelector<HTMLElement>("button.corner-action-primary")!;
          const [left, right] = Array.from(root.querySelectorAll<HTMLElement>(".corner-action-secondary > button"));
          const label = (button: HTMLElement) => button.querySelector<HTMLElement>("[data-corner-label]")!;
          const inspect = (el: HTMLElement, button: HTMLElement) => {
            const b = button.getBoundingClientRect();
            const tops: number[] = [];
            const outside: string[] = [];
            const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
            for (let n = walker.nextNode(); n; n = walker.nextNode()) {
              const node = n as Text;
              for (const match of (node.textContent ?? "").matchAll(/\S+/g)) {
                const range = document.createRange();
                range.setStart(node, match.index!);
                range.setEnd(node, match.index! + match[0].length);
                for (const rect of Array.from(range.getClientRects()).filter((r) => r.width > 0)) {
                  tops.push(rect.top);
                  if (rect.left < b.left - 0.5 || rect.right > b.right + 0.5 || rect.top < b.top - 0.5 || rect.bottom > b.bottom + 0.5) outside.push(match[0]);
                }
              }
            }
            const rows: number[] = [];
            for (const top of tops.sort((a, b) => a - b)) if (!rows.length || top - rows[rows.length - 1] > 5) rows.push(top);
            return { lines: rows.length, outside };
          };
          const inside = (button: HTMLElement, el: Element) => {
            const b = button.getBoundingClientRect(), r = el.getBoundingClientRect();
            return r.left >= b.left - 0.5 && r.right <= b.right + 0.5 && r.top >= b.top - 0.5 && r.bottom <= b.bottom + 0.5;
          };
          const secondary = root.querySelector<HTMLElement>(".corner-action-secondary")!;
          const heights = () => [main, left, right, secondary, root].map((el) => Math.round(el.getBoundingClientRect().height));
          let rest = heights();
          const problems: string[] = [];
          const measure = (name: string, checkArrow: boolean) => {
            for (const [part, button] of [["main", main], ["left", left], ["right", right]] as const) {
              const el = label(button);
              const text = inspect(el, button);
              if (text.lines > 2) problems.push(`${name}: ${part} needs ${text.lines} lines`);
              if (text.outside.length > 0) problems.push(`${name}: ${part} words outside its button: ${text.outside.join(" ")}`);
              if (!inside(button, el)) problems.push(`${name}: ${part} label is outside its button`);
            }
            const now = heights();
            if (now.some((h, i) => h !== rest[i])) problems.push(`${name}: a row grew (${rest.join(",")} -> ${now.join(",")})`);
            if (!checkArrow) return;
            const turnLabel = label(left);
            const svg = turnLabel.querySelector("svg");
            const wordRects: DOMRect[] = [];
            const walker = document.createTreeWalker(turnLabel, NodeFilter.SHOW_TEXT);
            for (let n = walker.nextNode(); n; n = walker.nextNode()) {
              const node = n as Text;
              for (const match of (node.textContent ?? "").matchAll(/\S+/g)) {
                const range = document.createRange();
                range.setStart(node, match.index!);
                range.setEnd(node, match.index! + match[0].length);
                const rect = range.getBoundingClientRect();
                if (rect.width > 0) wordRects.push(rect);
              }
            }
            const lastWord = wordRects[wordRects.length - 1];
            if (!svg || !lastWord) {
              problems.push(`${name}: pass-turn arrow or last word missing`);
            } else {
              const arrow = svg.getBoundingClientRect();
              const lineHeight = parseFloat(getComputedStyle(turnLabel).lineHeight);
              if (Math.abs(arrow.top - lastWord.top) > lineHeight / 2) problems.push(`${name}: pass-turn arrow is not on the last word's line`);
              if (!inside(left, svg)) problems.push(`${name}: pass-turn arrow is outside its button`);
            }
          };
          await frames();
          measure("rendered", true);
          const mainLabel = label(main);
          for (const text of mainLabels) {
            mainLabel.textContent = text;
            await frames();
            measure(`main "${text}"`, true);
          }
          mainLabel.textContent = mainLabels[0];
          await frames();
          const leftLabel = label(left);
          const textNodes: Text[] = [];
          const walker = document.createTreeWalker(leftLabel, NodeFilter.SHOW_TEXT);
          for (let n = walker.nextNode(); n; n = walker.nextNode()) textNodes.push(n as Text);
          if (textNodes.length === 0) {
            problems.push("the pass-turn label has no text to swap");
          } else {
            // Keep the pass-turn markup (the nowrap span and arrow); swap only its plain text nodes.
            textNodes[0].data = stopPassing;
            for (const node of textNodes.slice(1)) node.data = "";
            await frames();
            measure(`left "${stopPassing}"`, false);
          }
          // End turn in its own markup: the last word shares the nowrap span with the arrow, the words before it stand in front.
          const turnWords = endTurn.split(" ");
          const lastPart = leftLabel.querySelector("span")!;
          Array.from(lastPart.childNodes).find((node) => node.nodeType === Node.TEXT_NODE)!.nodeValue = turnWords.pop()!;
          while (lastPart.previousSibling) lastPart.previousSibling.remove();
          if (turnWords.length > 0) lastPart.before(`${turnWords.join(" ")} `);
          await frames();
          // A long End turn may stack the row, on your own turn as here: its own heights count.
          rest = heights();
          measure(`left "${endTurn}"`, true);
          return problems;
        }, { mainLabels, stopPassing: actionButton.stopPassing, endTurn: actionButton.endTurn });
        expect(problems).toEqual([]);
      });
    }
  });
}

// The 768px portrait rail, with the longest of the new words: every label stays whole, inside its button, and off its
// neighbours. The panel reaching the hand row there is main's layout, in every language (see expectCleanPanel).
test.describe("another player's turn, 768px", () => {
  test.use({ viewport: { width: 768, height: 1024 } });

  for (const language of ["de", "pl"]) {
    test(`${language}: Pass Priority, Pass All and Resolve all fit over a stack`, async ({ page }) => {
      const { advance, actionButton } = game(language);
      await load(page, state(4, "PreCombatMain", { populated: true, active: 1, stack: true }), language, true);
      await expect(page.locator("[data-action-button-panel]").getByRole("button", { name: advance.passPriority, exact: true })).toBeEnabled();
      const measured = await measureCornerPanel(page);
      expect(measured.rows.flatMap((row) => row.buttons.map((button) => button.text))).toEqual([advance.passPriority, actionButton.passAll, actionButton.resolveAll]);
      expectCleanPanel(measured, { touch: false, handRow: false });
    });
  }
});

// Text does not scale evenly with its size, so a label shrunk to the size that should fit can still be a hair too wide and wrap out of its
// 28px button. Which width shows that depends on the font, so the panel is taken through 60 of them.
test("a label drawn smaller to fit stays on one line at every panel width", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await load(page, state(4, "PreCombatMain", { populated: true, active: 1, stack: true }), "pl", true);
  const panel = page.locator("[data-action-button-panel]");
  await expect(panel.getByRole("button", { name: game("pl").actionButton.passAll, exact: true })).toBeEnabled();
  const { shrunk, widths, problems } = await panel.evaluate(async (element) => {
    const root = element as HTMLElement;
    const frames = () => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    const problems: string[] = [];
    const widths = new Set<number>();
    let shrunk = 0;
    const widest = root.clientWidth + 20;
    for (let width = widest; width > widest - 60; width--) {
      // The fit runs a frame after the resize is seen, so each reading waits past it.
      root.style.width = `${width}px`;
      await frames();
      await frames();
      for (const button of Array.from(root.querySelectorAll<HTMLElement>("button[data-corner-fit-px]:not([data-corner-fit-wrap])"))) {
        const range = document.createRange();
        range.selectNodeContents(button.querySelector("[data-corner-label]")!);
        const tops = Array.from(range.getClientRects()).filter((rect) => rect.width > 0).map((rect) => rect.top);
        if (tops.length > 0) shrunk++;
        if (Math.max(...tops) - Math.min(...tops) > 5) problems.push(`${button.textContent} wraps at ${width}px, ${button.style.fontSize}`);
      }
      // A label may only wrap when it does not fit on one line at the smallest size either.
      for (const button of Array.from(root.querySelectorAll<HTMLElement>("button[data-corner-fit-wrap]"))) {
        const label = button.querySelector<HTMLElement>("[data-corner-label]")!;
        const style = getComputedStyle(button);
        const saved = label.style.cssText;
        label.style.cssText += ";white-space:nowrap;width:max-content;min-width:max-content";
        const need = label.offsetWidth;
        label.style.cssText = saved;
        const room = button.clientWidth - Number.parseFloat(style.paddingLeft) - Number.parseFloat(style.paddingRight);
        if (need < room - 1) problems.push(`${button.textContent} wraps at ${width}px though ${need}px fit in ${room}px`);
      }
      widths.add(root.clientWidth);
    }
    return { shrunk, widths: widths.size, problems };
  });
  expect(shrunk, "some labels were drawn smaller on one line").toBeGreaterThan(5);
  expect(widths, "the panel really took different widths").toBeGreaterThan(30);
  expect(problems).toEqual([]);
});

// On a 320px phone and a mouse desktop, in Spanish (the widest End turn): the viewer passes their last step, and as the turn goes to
// the other player End turn becomes Pass All. Read in every frame of that change, with motion on.
for (const [width, height, touch] of [[320, 568, true], [1024, 768, false]] as const) {
  test.describe(`the turn changes hands, ${width}x${height}`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch, isMobile: touch });

    test("es: End turn becomes Pass All without moving or changing size, inside the panel", async ({ page }) => {
      const { actionButton, advance } = game("es");
      await load(page, state(2, "End", { populated: true }), "es", true, 1);
      const panel = page.locator("[data-action-button-panel]");
      await expect(panel.getByRole("button", { name: actionButton.endTurn, exact: true })).toBeEnabled();
      await page.evaluate(() => {
        const seen: { text: string; box: number[]; spill: number }[] = [];
        Object.assign(window, { __turnButton: seen });
        const look = () => {
          const button = document.querySelector<HTMLElement>("[data-action-button-panel] .corner-action-turn");
          if (button) {
            const box = button.getBoundingClientRect(), around = button.closest("[data-action-button-panel]")!.getBoundingClientRect();
            seen.push({
              text: button.querySelector("[data-corner-label]")!.textContent!.trim(),
              box: [box.x, box.y, box.width, box.height],
              spill: Math.max(around.left - box.left, box.right - around.right, around.top - box.top, box.bottom - around.bottom),
            });
          }
          requestAnimationFrame(look);
        };
        look();
      });
      await panel.getByRole("button", { name: advance.toNextTurn, exact: true }).click();
      await expect(panel.getByRole("button", { name: actionButton.passAll, exact: true })).toBeEnabled();
      // Until the crossfade has ended.
      await expect(page.locator(".corner-action-fading")).toHaveCount(0);
      const seen = await page.evaluate(() => (window as unknown as { __turnButton: { text: string; box: number[]; spill: number }[] }).__turnButton);
      expect([...new Set(seen.map(({ text }) => text))]).toEqual([actionButton.endTurn, actionButton.passAll]);
      const moved = seen.filter(({ box }) => box.some((value, side) => Math.abs(value - seen[0].box[side]) > 0.5));
      expect(moved).toEqual([]);
      expect(Math.max(...seen.map(({ spill }) => spill))).toBeLessThanOrEqual(0.5);
    });
  });
}

for (const viewport of VIEWPORTS) {
  test.describe(`${viewport.width}px`, () => {
    test.use({ viewport: { width: viewport.width, height: viewport.height } });

    // Neighbours driven into their real states: a populated hand, a standing yield (the chip renders nothing without one), the
    // status row, and the open log; then every other visible control is checked for overlap with the pass buttons.
    for (const language of viewport.locales) {
      test(`${language}: with a populated hand, a standing yield and the log open, nothing overlaps the pass buttons`, async ({ page }) => {
        const strings = game(language);
        const common = read(`../src/i18n/locales/${language}/common.json`);
        await load(page, state(3, "PreCombatMain", { populated: true, yields: true }), language);
        const main = strings.advance.goTo.BeginCombat;
        const secondary = strings.actionButton.endTurn;
        await expect(page.getByRole("button", { name: main, exact: true })).toBeEnabled();
        // The standing-yield chip is rendered (proves the engine kept the yield and the chip mounted).
        await expect(page.getByRole("button", { name: new RegExp(strings.priorityYield.menuButtonShortActive) })).toBeVisible();
        // The hand badge (its accessible name has no catalog key in every locale, so it is asserted in English only).
        if (language === "en") await expect(page.getByRole("button", { name: "View full hand (7 cards)" })).toBeVisible();
        const logLabel = strings.log.panelLabel;
        const panel = page.locator(`aside[aria-label="${logLabel}"]`);
        // Wide screens may already show the log; open it from the game menu only when it is closed.
        if (!(await panel.isVisible())) {
          await page.getByRole("button", { name: common.gameMenu.menu, exact: true }).first().click();
          await page.getByText(common.gameMenu.openGameLog, { exact: true }).click();
        }
        await expect(panel).toBeVisible();
        const { passCount, found, seen } = await overlapsWithPassButtons(page, [main, secondary], logLabel);
        console.log(`OVERLAP ${language} ${viewport.width}px ${JSON.stringify(found)} seen ${JSON.stringify(seen)}`);
        expect(passCount).toBe(2);
        // The probe must actually see every neighbour class in this populated scene (the status line is the TurnStatusLine
        // element, not any [role=status] such as a banner or toast), or a dropped selector would pass silently.
        expect(seen.button).toBeGreaterThan(2);
        expect(seen.log).toBeGreaterThan(0);
        expect(seen.hand).toBeGreaterThan(0);
        expect(seen.status).toBeGreaterThan(0);
        // The status row renders on the wide layout only (not at 768), so it is asserted at 1440 only.
        if (viewport.width >= 1440) expect(seen.row).toBeGreaterThan(0);
        expect(found).toEqual([]);
        expect(await noOverflow(page)).toBe(true);

        // The longest step name of this locale, chosen by measured rendered width in the button's own font (not by string length),
        // is swapped into the real main button, and the same overlap probe runs again. The engine does not hold a Declare
        // Attackers pass window in this fixture, so this part is a text swap, not an engine result.
        const mainButton = page.getByRole("button", { name: main, exact: true });
        const longest = await mainButton.evaluate((el, names) => {
          const probe = document.createElement("span");
          probe.style.cssText = "position:absolute;visibility:hidden;white-space:nowrap";
          probe.style.font = getComputedStyle(el).font;
          document.body.appendChild(probe);
          let best = names[0];
          let bestWidth = 0;
          for (const name of names) { probe.textContent = name; const w = probe.getBoundingClientRect().width; if (w > bestWidth) { best = name; bestWidth = w; } }
          probe.remove();
          return best;
        }, [...Object.values<string>(strings.advance.goTo), strings.advance.passPriority, strings.advance.toNextTurn]);
        await mainButton.evaluate((el, { main, longest }) => {
          const label = Array.from(el.querySelectorAll(".corner-action-label")).find((node) => node.textContent?.trim() === main);
          if (!label) throw new Error(`Missing primary pass label: ${main}`);
          label.textContent = longest;
        }, { main, longest });
        const swapped = await overlapsWithPassButtons(page, [longest, secondary], logLabel);
        expect(swapped.seen.hand).toBeGreaterThan(0);
        expect(swapped.seen.log).toBeGreaterThan(0);
        expect(swapped.seen.status).toBeGreaterThan(0);
        if (viewport.width >= 1440) expect(swapped.seen.row).toBeGreaterThan(0);
        console.log(`OVERLAP-LONGEST ${language} ${viewport.width}px ${JSON.stringify(longest)} ${JSON.stringify(swapped.found)}`);
        expect(swapped.passCount).toBe(2);
        expect(swapped.found).toEqual([]);
        expect(await noOverflow(page)).toBe(true);
        for (const text of [longest, secondary]) {
          const el = page.getByRole("button", { name: text, exact: true });
          const box = await el.boundingBox();
          expect(box).not.toBeNull();
          expect(box!.x).toBeGreaterThanOrEqual(0);
          expect(box!.y).toBeGreaterThanOrEqual(0);
          expect(box!.y + box!.height).toBeLessThanOrEqual(viewport.height + 1);
          expect(box!.x + box!.width).toBeLessThanOrEqual(viewport.width + 1);
          expect(await el.evaluate((node) => node.scrollWidth > node.clientWidth + 1)).toBe(false);
        }
      });
    }

    // A stack object: under Full Control the engine holds it, the pass buttons give way to Resolve and Resolve all.
    if (viewport.stack) test("a held stack object: Resolve and Resolve all do not overlap their neighbours", async ({ page }) => {
      const strings = game("en");
      await observeEngine(page);
      await load(page, state(3, "PreCombatMain", { populated: true, yields: true, stack: true }), "en", true);
      // The saved Full Control preference is applied by a SetPriorityPassingMode request after load; wait for the engine to finish it
      // (nothing in flight, that action completed) before reading the stack scene.
      await expect.poll(() => page.evaluate(() => {
        const seen = window as unknown as Observation;
        return seen.passPending === 0 && seen.passCompleted.includes("SetPriorityPassingMode");
      })).toBe(true);
      await expect(page.getByRole("button", { name: strings.actionButton.resolve, exact: true })).toBeEnabled();
      // Two yield controls are on screen in the stack scene (the status-row chip and a round stack-side button); both are checked below.
      await expect(page.getByRole("button", { name: new RegExp(strings.priorityYield.menuButtonShortActive) }).first()).toBeVisible();
      const common = read("../src/i18n/locales/en/common.json");
      const panel = page.locator(`aside[aria-label="${strings.log.panelLabel}"]`);
      if (!(await panel.isVisible())) {
        await page.getByRole("button", { name: common.gameMenu.menu, exact: true }).first().click();
        await page.getByText(common.gameMenu.openGameLog, { exact: true }).click();
      }
      await expect(panel).toBeVisible();
      const { passCount, found, seen } = await overlapsWithPassButtons(page, [strings.actionButton.resolve, strings.actionButton.resolveAll], strings.log.panelLabel);
      expect(passCount).toBe(2);
      expect(seen.log).toBeGreaterThan(0);
      expect(seen.hand).toBeGreaterThan(0);
      expect(found).toEqual([]);
      expect(await noOverflow(page)).toBe(true);
    });
  });
}

// One press answers one decision, and changes the button once: to the next decision.
test.describe("one press, one pass", () => {
  test.use({ viewport: { width: 1440, height: 900 } });
  const mainButton = (page: Page) => page.locator('[data-action-button-panel] [data-corner-slot="main"]:not(.corner-action-fading *)');
  /** Four Lightning Bolts on the viewer's turn, all aimed at different legal targets. */
  const fourOnStack = () => {
    const base = state(2, "PreCombatMain", { populated: true });
    const spells = [{ Player: 0 }, { Player: 1 }, { Object: 101 }, { Object: 102 }]
      .map((target, i) => bolt(400 + i, target));
    return {
      ...base,
      objects: { ...base.objects, ...Object.fromEntries(spells.map(({ spell }) => [spell.id, spell])) },
      stack: spells.map(({ entry }) => entry),
    };
  };
  const onStack = (page: Page) => page.evaluate(() => [...new Set(Array.from(
    document.querySelectorAll("[data-stack-entry]"), (entry) => Number(entry.getAttribute("data-stack-entry")),
  ))].sort((a, b) => a - b));
  const stackIds = [400, 401, 402, 403];
  const expectFourBolts = async (page: Page) => {
    await expect(page.locator('[data-stack-entry][aria-label*="Lightning Bolt"]')).toHaveCount(4);
  };
  type Faces = Window & { faces: string[] };
  /** Every face the main button shows from now on, frame by frame: its words, and whether it looks switched off. */
  const watchFaces = (page: Page) => page.evaluate(() => {
    const seen = window as unknown as Faces;
    seen.faces = [];
    const look = () => {
      const button = Array.from(document.querySelectorAll<HTMLButtonElement>('[data-action-button-panel] [data-corner-slot="main"]')).find((each) => !each.closest(".corner-action-fading"));
      const face = button ? `${button.querySelector("[data-corner-label]")?.textContent?.trim()}${button.matches(':disabled, [aria-disabled="true"]:not([data-corner-still])') ? " (off)" : ""}` : "none";
      if (seen.faces.at(-1) !== face) seen.faces.push(face);
      requestAnimationFrame(look);
    };
    look();
  });
  const faces = (page: Page) => page.evaluate(() => (window as unknown as Faces).faces);

  for (const speed of [1, 0]) {
    test(`holding Space resolves one of four, at speed ${speed}, and the next press the next one`, async ({ page }) => {
      await load(page, fourOnStack(), "en", true, speed);
      await expect(mainButton(page)).toBeEnabled();
      await expectFourBolts(page);
      for (let i = 0; i < 40; i++) { await page.keyboard.down(" "); await page.waitForTimeout(33); }
      await page.waitForTimeout(2500);
      expect(await onStack(page)).toEqual(stackIds.slice(0, 3));
      await page.keyboard.up(" ");
      await expect(mainButton(page)).toBeEnabled();
      await page.keyboard.press(" ");
      await expect.poll(() => onStack(page)).toEqual(stackIds.slice(0, 2));
    });
  }

  test("four calm clicks resolve four, and the button only ever says what it does", async ({ page }) => {
    await load(page, fourOnStack(), "en", true, 1);
    await expect(mainButton(page)).toBeEnabled();
    await expectFourBolts(page);
    await watchFaces(page);
    for (let left = 3; left >= 0; left--) {
      await expect(mainButton(page)).toBeEnabled();
      await mainButton(page).click();
      await expect.poll(() => onStack(page)).toEqual(stackIds.slice(0, left));
      // The next click starts outside the double-press interval, even if resolution is fast.
      if (left > 0) await page.waitForTimeout(250);
    }
    await expect(mainButton(page)).toBeEnabled();
    const seen = await faces(page);
    // Between two decisions it is its own words, switched off: never other words, and never back and forth.
    expect(seen.filter((face) => /Waiting|none/.test(face))).toEqual([]);
    expect(seen.length, seen.join(" > ")).toBeLessThanOrEqual(9);
  });

  test("somebody else decides for longer than a second: the button says Waiting, and takes nothing", async ({ page }) => {
    const mine = state(2, "PreCombatMain", { populated: true, stack: true });
    const theirs = { ...mine, priority_player: 1, waiting_for: { type: "Priority", data: { player: 1 } } };
    const { passes: passed, deliver } = await openOnlineFixture(page, mine, {
      database, playerCount: 2, legalActions: [{ type: "PassPriority" }], offersPass: true, afterPass: theirs,
    });
    const button = mainButton(page);
    await expect(button).toBeEnabled({ timeout: 30_000 });
    await page.waitForTimeout(1500);
    const word = (await button.textContent())!.trim();
    // Every face in turn, frame by frame, so that no check depends on when it happens to look.
    await watchFaces(page);
    await button.click();
    await expect(button).toHaveText("Waiting");
    // It was switched off under its own word before it said so.
    expect(await faces(page)).toEqual([word, `${word} (off)`, "Waiting (off)"]);
    await page.keyboard.press(" ");
    expect(passed).toHaveLength(1);
    deliver(mine, []);
    await expect(button).toHaveText(word);
    await expect(button).toBeEnabled();
  });

  test("releasing Enter preserves a held Space across a replacement Resolve offer", async ({ page }) => {
    const empty = state(3, "PreCombatMain", { populated: true });
    const theirs = { ...empty, priority_player: 1, waiting_for: { type: "Priority", data: { player: 1 } } };
    const b = bolt(400, { Player: 0 }, 1);
    const c = bolt(401, { Player: 0 }, 2);
    const twoBolts = {
      ...empty,
      objects: { ...empty.objects, [b.spell.id]: b.spell, [c.spell.id]: c.spell },
      stack: [b.entry, c.entry],
    };
    const afterConcession = {
      ...empty,
      players: empty.players.map((player: Player) => player.id === 2 ? { ...player, is_eliminated: true } : player),
      objects: Object.fromEntries(Object.entries(twoBolts.objects).filter(([, card]) => !(typeof card === "object" && card !== null && "owner" in card && card.owner === 2))),
      battlefield: empty.battlefield.filter((id: number) => id !== 103),
      stack: [b.entry],
    };
    const { passes, deliver } = await openOnlineFixture(page, empty, {
      database, playerCount: 3, legalActions: [{ type: "PassPriority" }], offersPass: true, afterPass: theirs,
    });
    const button = mainButton(page);
    await expect(button).toBeEnabled();
    await page.keyboard.press("Tab");
    await button.focus();
    await page.keyboard.down("Enter");
    await expect.poll(() => passes).toEqual(["pass-0"]);
    await expect(button).toHaveText("Waiting");
    deliver(twoBolts, []);
    await expect.poll(() => onStack(page)).toEqual([400, 401]);
    await expect(button).toHaveText("Resolve");
    await expect(button).toBeEnabled();
    await button.focus();
    await page.keyboard.down("Enter"); // A repeat on the new window is still the original press.
    await page.keyboard.down(" ");
    await page.keyboard.up("Enter");

    // The authority publishes the state after C concedes (CR 800.4a).
    deliver(afterConcession, []);
    await expect.poll(() => onStack(page)).toEqual([400]);
    await expect(button).toHaveText("Resolve");
    await expect(button).toBeEnabled();
    await expect(button).toBeFocused();
    // Give the old keyup cleanup and the initial pass's double-press window time to expire.
    await page.waitForTimeout(250);
    await page.keyboard.up(" ");
    await page.waitForTimeout(250);
    expect(passes).toEqual(["pass-0"]);

    await page.keyboard.press(" ");
    await expect.poll(() => passes).toEqual(["pass-0", "pass-3"]);
  });

  for (const input of ["Space", "pointer"] as const) {
    test(`Pass All drops a held ${input} when its Fewer stops offer is replaced`, async ({ page }) => {
      const snapshot = state(3, "PreCombatMain", { populated: true, active: 1 });
      const base = {
        ...snapshot,
        turn_decision_controller: 1,
        derived: { ...snapshot.derived, turn: { owner: { type: "Individual", data: 1 } } },
      };
      const first = bolt(400, { Player: 0 }, 1);
      const second = bolt(401, { Player: 0 }, 2);
      const mine = { ...base, objects: { ...base.objects, [first.spell.id]: first.spell }, stack: [first.entry] };
      const replacement = {
        ...mine, objects: { ...mine.objects, [second.spell.id]: second.spell }, stack: [first.entry, second.entry],
      };
      const { deliver, passTurns } = await openOnlineFixture(page, mine, {
        database, playerCount: 3, legalActions: [{ type: "PassPriority" }],
        offersPass: true, offersPassTurn: true, preferences: { priorityPassingMode: "SkipLowUseWindows" },
      });
      const button = page.locator('[data-action-button-panel] button[data-corner-press="passAll"]:not(.corner-action-fading *)');
      await expect(button).toHaveText("Pass All");
      await expect(button).toBeEnabled();
      if (input === "Space") {
        await page.keyboard.press("Tab");
        await button.focus();
        await page.keyboard.down(" ");
      } else {
        await button.hover();
        await page.mouse.down();
      }
      deliver(replacement, []);
      await expect.poll(() => onStack(page)).toEqual([400, 401]);
      await expect(button).toHaveText("Pass All");
      await expect(button).toBeEnabled();
      if (input === "Space") {
        await expect(button).toBeFocused();
        await page.keyboard.up(" ");
      } else {
        await button.hover();
        await page.mouse.up();
      }
      await page.waitForTimeout(250);
      expect(passTurns).toEqual([]);

      // A new press on the very same button can submit the replacement.
      if (input === "Space") await page.keyboard.press(" ");
      else await button.click();
      await expect.poll(() => passTurns).toEqual(["pass-turn.0.1.pass-turn"]);
    });
  }

  test("a Stop queued behind an accepted pass tells the player to try again after reconnect", async ({ page }) => {
    const held = read("../src/test-fixtures/pass-turn-envelopes/held-own-seat.json");
    const armed = read("../src/test-fixtures/pass-turn-envelopes/armed-not-held.json");
    const base = state(3, "PreCombatMain", { populated: true });
    const { spell, entry } = bolt(400, { Player: 0 }, 1);
    const mine = { ...base, objects: { ...base.objects, [spell.id]: spell }, stack: [entry], auto_pass: held.autoPass };
    const theirs = { ...mine, priority_player: 1, waiting_for: { type: "Priority", data: { player: 1 } } };
    let disconnect!: () => void;
    const loseFirstPassReply = new Promise<void>((resolve) => { disconnect = resolve; });
    const { actions, passes, sockets } = await openOnlineFixture(page, mine, {
      database, playerCount: 3, legalActions: [{ type: "PassPriority" }], offersPass: true,
      afterPass: theirs, resume: true, loseFirstPassReply,
      passTurnInteractions: { before: held.viewerInteraction, after: armed.viewerInteraction },
      afterStop: {
        state: { ...theirs, auto_pass: {} },
        viewerInteraction: { ...armed.viewerInteraction, passTurnCancelSeats: [] },
      },
    });
    const button = mainButton(page);
    const stop = page.getByRole("button", { name: "Stop passing", exact: true });
    await expect(button).toHaveText("Resolve");
    await button.click();
    await expect.poll(() => passes.length).toBe(1);
    await stop.click();
    expect(actions.some(({ action }) => action.type === "CancelAutoPass")).toBe(false);
    disconnect();

    await expect.poll(() => sockets.length).toBe(2);
    await expect(page.locator("[data-action-button-panel]").getByRole("status")).toHaveText("Passing…");
    await expect(stop).toBeEnabled();
    const notice = page.getByText("Could not confirm Stop", { exact: true });
    await expect(notice).toBeVisible();
    await expect(page.getByText("If passing is still active after reconnecting, press Stop again.")).toBeVisible();
    expect(actions.some(({ action }) => action.type === "CancelAutoPass")).toBe(false);
    await stop.click();
    await expect.poll(() => actions.filter(({ action }) => action.type === "CancelAutoPass").map(({ socket }) => sockets.indexOf(socket))).toEqual([1]);
    await expect(stop).toBeHidden();
    await expect(notice).toBeHidden();
  });

  test("a Space let go on a held End turn ends nothing, and a fresh Space ends the turn once", async ({ page }) => {
    const mine = state(2, "PreCombatMain", { populated: true, stack: true });
    const theirs = { ...mine, priority_player: 1, waiting_for: { type: "Priority", data: { player: 1 } } };
    const { passes: passed, actions, deliver } = await openOnlineFixture(page, mine, {
      database, playerCount: 2, legalActions: [{ type: "PassPriority" }], offersPass: true, afterPass: theirs,
    });
    const endTurn = page.locator('[data-action-button-panel] button[data-corner-press="endTurn"]:not(.corner-action-fading *)');
    const setAutoPasses = () => actions.filter(({ action }) => action.type === "SetAutoPass").length;
    await expect(mainButton(page)).toBeEnabled({ timeout: 30_000 });
    // Where each Space goes down. Noted in the page: the buttons are kept for one second only, too short to ask from here.
    await page.evaluate(() => {
      const seen = window as unknown as { downs: string[] };
      seen.downs = [];
      window.addEventListener("keydown", (event) => {
        const button = event.target as HTMLElement;
        if (event.key === " ") seen.downs.push(`${button.dataset.cornerPress}${button.getAttribute("aria-disabled") === "true" ? " (off)" : ""}`);
      }, true);
    });
    // Reached by Tab, Space belongs to the focused button and not to the page's pass shortcut.
    await page.keyboard.press("Tab");
    await mainButton(page).focus();
    await page.keyboard.press(" ");
    // The next window is another seat's: End turn is kept, switched off.
    await endTurn.focus();
    await page.keyboard.down(" ");
    await expect.poll(() => passed.length).toBe(1);
    deliver(mine, []);
    expect(await page.evaluate(() => (window as unknown as { downs: string[] }).downs[1])).toBe("endTurn (off)");
    // The viewer's window comes back before the key is let go: the button is live and still has the focus.
    await expect(endTurn).toBeEnabled();
    await expect(endTurn).toBeFocused();
    await page.keyboard.up(" ");
    // Let any request from the release reach the fixture before looking.
    await page.waitForTimeout(300);
    expect(setAutoPasses()).toBe(0);
    // A fresh press counts, once.
    await page.keyboard.press(" ");
    await expect.poll(setAutoPasses).toBe(1);
    await page.waitForTimeout(300);
    expect(setAutoPasses()).toBe(1);
  });

  /** A point that really lands on the given hand card: the fan overlaps and bars cover its lower edge. */
  const pointOn = async (page: Page, id: number) => {
    const at = () => page.evaluate((objectId) => {
      const card = document.querySelector(`[data-hand-card][data-object-id="${objectId}"]`);
      if (!card) return null;
      const r = card.getBoundingClientRect();
      for (let fy = 0.15; fy <= 0.9; fy += 0.05) for (let fx = 0.1; fx <= 0.9; fx += 0.05) {
        const x = r.left + r.width * fx, y = r.top + r.height * fy;
        if (x < 0 || y < 0 || x > innerWidth - 1 || y > innerHeight - 1) continue;
        if (document.elementFromPoint(x, y)?.closest("[data-hand-card]") === card) return { x, y };
      }
      return null;
    }, id);
    await expect.poll(at).not.toBeNull();
    return (await at())!;
  };

  test("a lifted card holds the game's own pass, and Space passes once", async ({ page }) => {
    await observeEngine(page);
    // No motion delays the card or the draw; the pace still sets the automatic pass's beat.
    await page.emulateMedia({ reducedMotion: "reduce" });
    // Upkeep with a populated board and hand is a window the engine hands the game to pass by itself. The slow pace
    // leaves time to pick a card up before the beat, which still falls inside the time the card is held.
    await load(page, state(2, "Upkeep", { populated: true }), "en", false, 25);
    const button = mainButton(page);
    const hand = page.locator("[data-hand-card]");
    await expect(button).toHaveText("Go to Draw");
    await expect(button).toHaveAttribute("aria-disabled", "true");
    await expect(hand).toHaveCount(7);
    const card = 13;
    const from = await pointOn(page, card);
    await page.mouse.move(from.x, from.y);
    await expect(page.locator(`[data-hand-card][data-object-id="${card}"]`).locator("..")).toHaveAttribute("data-hand-peek", "active");
    await page.mouse.down();
    await page.mouse.move(from.x, from.y - 30, { steps: 4 });
    // Picked up, the window is the player's to pass, and it does not pass itself while the card is held.
    await expect(button).toBeEnabled();
    await expect(button).toHaveText("Go to Draw");
    await page.waitForTimeout(5300);
    expect(await viewerPasses(page)).toBe(0);
    await expect(button).toHaveText("Go to Draw");
    // One pass, by Space, while the card is still held; the draw moves the game on.
    await page.keyboard.press(" ");
    await expect.poll(() => viewerPasses(page)).toBe(1);
    await expect(hand).toHaveCount(8);
    expect(await viewerPasses(page)).toBe(1);
    await page.mouse.move(from.x, from.y, { steps: 4 });
    await page.mouse.up();
  });

  // Every animation the panel starts is held, and then stepped through, so that each frame of a change is looked at
  // however slow the machine is. `strength` is how strongly each word on the main button shows: a picture of the old
  // button lies over the new one and takes that much from it.
  type Held = Window & { hold?: boolean | "slow" };
  const holdAnimations = (page: Page) => page.addInitScript(() => {
    const animate = Element.prototype.animate;
    Element.prototype.animate = function (...args) {
      const animation = animate.apply(this, args);
      const hold = (window as unknown as Held).hold;
      if (hold === "slow") animation.playbackRate = 0.001;
      else if (hold) animation.pause();
      return animation;
    };
  });
  // Steps every held animation through one change. Each frame gives how strongly the old and the new words show (a
  // picture of the old button lies over the new one and takes that much from it) and, from the pixels of the button, how
  // much ink is on it and how far it is from the frame before.
  const FRAMES = 20;
  const mainBox = async (page: Page) => (await mainButton(page).boundingBox())!;
  const seek = (page: Page, ms: number | null, part = 0) => page.evaluate(({ ms, part }) => {
    const panel = document.querySelector("[data-action-button-panel]")!;
    for (const each of panel.getAnimations({ subtree: true })) {
      if (each instanceof CSSTransition || each instanceof CSSAnimation) continue;
      each.currentTime = ms ?? Number(each.effect!.getComputedTiming().duration) * part * 0.999;
    }
  }, { ms, part });

  async function pressThroughWaitingFade(page: Page, input: "pointer" | "global Space" | "focused Space" | "focused Enter") {
    const mine = state(2, "PreCombatMain", { populated: true, stack: true });
    const theirs = { ...mine, priority_player: 1, waiting_for: { type: "Priority", data: { player: 1 } } };
    await holdAnimations(page);
    const { deliver, passes } = await openOnlineFixture(page, theirs, {
      database, playerCount: 2, afterPass: theirs, offersPass: true,
      legalActions: [{ type: "PassPriority" }], preferences: { animationSpeedMultiplier: 1 },
    });
    const button = mainButton(page);
    await expect(button).toHaveText("Waiting");
    await page.evaluate(() => { (window as unknown as Held).hold = "slow"; });
    deliver(mine, []);
    await expect(button).toHaveText("Resolve");
    await expect(button).toBeEnabled();
    await expect.poll(() => button.evaluate((el) => el.getAnimations({ subtree: true })
      .some((animation) => animation.playState === "running" && animation.playbackRate === 0.001))).toBe(true);
    if (input.startsWith("focused")) {
      // Set up keyboard focus independently of the page's tab order. Space and Enter below use native activation.
      await button.evaluate((el: HTMLElement) => {
        window.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", code: "Tab" }));
        el.focus();
        window.dispatchEvent(new KeyboardEvent("keyup", { key: "Tab", code: "Tab" }));
      });
      await expect(button).toBeFocused();
    }
    const key = input === "focused Enter" ? "Enter" : " ";
    const press = async () => {
      if (input !== "pointer") return page.keyboard.press(key);
      const point = await mainBox(page);
      await page.mouse.click(point.x + point.width / 2, point.y + point.height / 2);
    };

    await seek(page, null, 0.25);
    if (input === "focused Space") await page.keyboard.down(key);
    else await press();
    await seek(page, null, 0.75);
    if (input === "focused Space") await page.keyboard.up(key);
    await page.waitForTimeout(300);
    expect(passes).toHaveLength(0);
    await expect(button).toBeEnabled();
    await press();
    await expect.poll(() => passes.length).toBe(1);
  }

  test("pointer and global Space answer Resolve only after the midpoint of its fade from Waiting", async ({ page }) => {
    await pressThroughWaitingFade(page, "pointer");
    const context = page.context();
    await page.close();
    const keyboardPage = await context.newPage();
    await pressThroughWaitingFade(keyboardPage, "global Space");
  });

  for (const input of ["focused Space", "focused Enter"] as const) {
    test(`${input} answers Resolve only after the midpoint of its fade from Waiting`, async ({ page }) => {
      await pressThroughWaitingFade(page, input);
    });
  }
  const strengths = (page: Page) => page.evaluate(() => {
    const panel = document.querySelector("[data-action-button-panel]")!;
    const main = panel.querySelector('[data-corner-slot="main"]:not(.corner-action-fading *)')!;
    const box = main.getBoundingClientRect();
    const opacity = (el: Element) => Number(getComputedStyle(el).opacity);
    let old = 0, cover = 1;
    // A picture may carry the picture it took over from on top of itself.
    const walk = (picture: Element, above: number) => {
      const over = picture.querySelector(":scope > [data-corner-over]");
      const share = over ? opacity(over) : 0;
      const label = picture.querySelector(":scope > [data-corner-label]");
      if (label) old = Math.max(old, above * (1 - share) * opacity(label));
      if (over) walk(over, above * share);
    };
    for (const picture of Array.from(panel.querySelectorAll(".corner-action-fading > *"))) {
      if (Math.abs(picture.getBoundingClientRect().top - box.top) >= box.height / 2) continue;
      walk(picture, opacity(picture));
      cover *= 1 - opacity(picture);
    }
    return { old, new: opacity(main.querySelector("[data-corner-label]")!) * cover };
  });
  const pixels = (page: Page, shots: Buffer[]) => page.evaluate(async (pngs) => {
    const images = await Promise.all(pngs.map(async (png) => {
      const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${png}`)).blob());
      const context = new OffscreenCanvas(image.width, image.height).getContext("2d")!;
      context.drawImage(image, 0, 0);
      return context.getImageData(0, 0, image.width, image.height).data;
    }));
    const light = (data: Uint8ClampedArray, i: number) => (data[i]! + data[i + 1]! + data[i + 2]!) / 3;
    return images.map((data, frame) => {
      const lights = Array.from({ length: data.length / 4 }, (_, i) => light(data, i * 4));
      const fill = [...lights].sort((a, b) => a - b)[lights.length >> 1]!;
      let step = 0;
      const before = images[Math.max(0, frame - 1)]!;
      for (let i = 0; i < data.length; i += 4) for (let c = 0; c < 3; c++) step += Math.abs(data[i + c]! - before[i + c]!);
      // Words are what stands out from the button's own fill.
      return { ink: lights.filter((each) => each - fill > 25).length, step: step / (data.length / 4 * 3) };
    });
  }, shots.map((shot) => shot.toString("base64")));
  const throughChange = async (page: Page, name: string, lead?: Buffer) => {
    const clip = await mainBox(page);
    const shots = lead ? [lead] : [];
    const words: { old: number; new: number }[] = [];
    for (let frame = 0; frame <= FRAMES; frame++) {
      await seek(page, null, frame / FRAMES);
      words.push(await strengths(page));
      shots.push(await page.screenshot({ clip }));
    }
    const seen = await pixels(page, shots);
    console.log(`${name}: old/new ${words.map((each) => `${each.old.toFixed(2)}/${each.new.toFixed(2)}`).join(" ")}`);
    console.log(`${name}: ink ${seen.map((each) => each.ink).join(" ")}`);
    console.log(`${name}: step ${seen.map((each) => each.step.toFixed(1)).join(" ")}`);
    // In every frame a word can be read,
    expect(Math.min(...words.map((each) => Math.max(each.old, each.new)))).toBeGreaterThan(0.3);
    expect(Math.min(...seen.map((each) => each.ink))).toBeGreaterThan(Math.max(...seen.map((each) => each.ink)) / 5);
    // and the change is spread over the frames: none takes a large part of it.
    const steps = seen.map((each) => each.step);
    expect(Math.max(...steps)).toBeLessThan(steps.reduce((sum, each) => sum + each, 0) * 0.2 + 0.5);
    return { seen, shots };
  };

  test("words change with a cross-fade, also when the answer comes as Waiting is appearing", async ({ page }) => {
    const mine = state(2, "PreCombatMain", { populated: true, stack: true });
    const theirs = { ...mine, priority_player: 1, waiting_for: { type: "Priority", data: { player: 1 } } };
    await holdAnimations(page);
    const { deliver } = await openOnlineFixture(page, mine, {
      database, playerCount: 2, legalActions: [{ type: "PassPriority" }], offersPass: true, afterPass: theirs, preferences: { animationSpeedMultiplier: 1 },
    });
    const button = mainButton(page);
    await expect(button).toBeEnabled({ timeout: 30_000 });
    await page.waitForTimeout(1500);
    const word = (await button.textContent())!.trim();
    await button.click();
    await page.mouse.move(0, 0);
    await expect(button).not.toHaveAttribute("data-corner-still");
    await page.evaluate(() => { (window as unknown as Held).hold = true; });

    await expect(button).toHaveText("Waiting");
    await throughChange(page, "to Waiting");
    // Back to 50 ms after the word appeared, in the middle of its fade, and the answer comes then.
    await seek(page, 50);
    const then = await page.screenshot({ clip: await mainBox(page) });
    deliver(mine, []);
    await expect(button).toHaveText(word);
    const back = await throughChange(page, "Waiting turned back", then);
    // The first frame of the way back is what was on screen.
    expect(back.seen[1]!.step).toBeLessThan(3);

    await seek(page, null, 1);
    deliver(state(2, "PreCombatMain", { populated: true }), []);
    await expect(button).toHaveText("Go to Combat");
    await throughChange(page, "to Go to Combat");
  });

  test("the pointer's colour stays under it until the button dims", async ({ page }) => {
    const mine = state(2, "PreCombatMain", { populated: true, stack: true });
    const theirs = { ...mine, priority_player: 1, waiting_for: { type: "Priority", data: { player: 1 } } };
    await holdAnimations(page);
    await openOnlineFixture(page, mine, {
      database, playerCount: 2, legalActions: [{ type: "PassPriority" }], offersPass: true, afterPass: theirs, preferences: { animationSpeedMultiplier: 1 },
    });
    const button = mainButton(page);
    await expect(button).toBeEnabled({ timeout: 30_000 });
    await page.waitForTimeout(1500);
    const colour = () => button.evaluate((el) => getComputedStyle(el).backgroundColor);
    const plain = await colour();
    await button.hover();
    await expect.poll(colour).not.toBe(plain);
    await page.waitForTimeout(500);
    const hovered = await colour();
    await page.evaluate(() => { (window as unknown as Held).hold = true; });
    await button.click();
    // The main button's action goes by its word.
    const picture = page.locator(`[data-action-button-panel] .corner-action-fading > [data-corner-was="${(await button.textContent())!.trim()}"]`);
    await expect(picture).toBeAttached();
    expect(await picture.evaluate((el) => (el as HTMLElement).style.backgroundColor)).toBe(hovered);
  });

  /** Two clicks whose own times are `gap` ms apart, however late a busy machine hands the second one over. */
  async function clicksApart(page: Page, x: number, y: number, gap: number) {
    const cdp = await page.context().newCDPSession(page);
    const first = Date.now();
    for (const at of [first, first + gap]) {
      if (at > Date.now()) await page.waitForTimeout(at - Date.now());
      for (const type of ["mousePressed", "mouseReleased"] as const) {
        await cdp.send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1, timestamp: at / 1000 });
      }
    }
    await cdp.detach();
  }

  // Online the next window can be on screen before the second half of a double click: this stand-in server answers at once.
  for (const [name, act, passes] of [
    ["a double click passes once", (page: Page, x: number, y: number) => page.mouse.dblclick(x, y), 1],
    ["two clicks 100ms apart pass once", (page: Page, x: number, y: number) => clicksApart(page, x, y, 100), 1],
    ["two clicks half a second apart pass twice", (page: Page, x: number, y: number) => page.mouse.click(x, y).then(() => page.waitForTimeout(500)).then(() => page.mouse.click(x, y)), 2],
  ] as const) {
    test(`answered at once: ${name}`, async ({ page }) => {
      const { passes: passed } = await openOnlineFixture(page, state(2, "PreCombatMain", { populated: true, stack: true }), {
        database, playerCount: 2, legalActions: [{ type: "PassPriority" }], offersPass: true,
      });
      await expect(mainButton(page)).toBeEnabled({ timeout: 30_000 });
      await page.waitForTimeout(1500);
      const box = (await mainButton(page).boundingBox())!;
      await act(page, box.x + box.width / 2, box.y + box.height / 2);
      await page.waitForTimeout(1500);
      expect(passed).toHaveLength(passes);
      // The dropped click is gone, not kept: the next calm one counts.
      await expect(mainButton(page)).toBeEnabled();
      await mainButton(page).click();
      await expect.poll(() => passed.length).toBe(passes + 1);
    });
  }
});
