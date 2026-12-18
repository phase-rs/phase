// The pass buttons read the engine's published `derived.pass_destination` through the shipped Load Game State UI and the
// real WASM adapter: the destination below is computed by the engine, not injected. States carry the seat count in
// `format_config`, and a populated hand and board; the "already passed" state is reached by a real pass.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { expectCleanPanel, measureCornerPanel } from "./cornerPanelAudit";

const read = (path: string) => JSON.parse(readFileSync(new URL(path, import.meta.url), "utf8"));
const envelope = read("../../fixtures/adapter-contract/state_update.json");
const native = envelope.data.state;
const template = native.players[0];
const objectDefaults = read("../../fixtures/adapter-contract/game_object.json");

const game = (locale: string) => read(`../src/i18n/locales/${locale}/game.json`);

const database = {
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
};

function object(name: "forest" | "grizzly bears", id: number, owner: number, zone: "Hand" | "Battlefield" | "Library") {
  const card = database[name];
  const power = card.power === null ? null : Number(card.power);
  const toughness = card.toughness === null ? null : Number(card.toughness);
  return {
    ...objectDefaults, id, card_id: name === "forest" ? 1 : 2, owner, controller: owner, zone,
    name: card.name, base_name: card.name, card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
    power, base_power: power, toughness, base_toughness: toughness, loyalty: null, base_loyalty: null,
    color: name === "forest" ? [] : ["Green"], base_color: name === "forest" ? [] : ["Green"],
    keywords: [], base_keywords: [], abilities: [], base_abilities: [], trigger_definitions: [], base_trigger_definitions: [],
    static_definitions: [], base_static_definitions: [], replacement_definitions: [], base_replacement_definitions: [],
    counters: {}, timestamp: 1, entered_battlefield_turn: 0,
  };
}

// A made-up permanent (not a card) is the source, so no real card is given an ability it does not print.
const STACK_SOURCE = "Test Stun Source";
// A trigger of the viewer's own on the stack, for the stack scene (the engine holds it only under Full Control).
const stackTrigger = {
  effect: { type: "PutCounter", counter_type: "Stun", count: { type: "Fixed", value: 1 }, target: { type: "ParentTarget" } },
  source_id: 101, controller: 0, targets: [], description: "Put a stun counter.",
};

function state(seats: number, phase: string, { populated = false, active = 0, stack = false, yields = false } = {}) {
  const objects = populated ? [
    ...Array.from({ length: 7 }, (_, i) => object("forest", 10 + i, 0, "Hand")),
    ...Array.from({ length: seats }, (_, seat) => object("grizzly bears", 101 + seat, seat, "Battlefield")),
    // A seat that draws from an empty library loses, so the Upkeep to Draw cases keep every library non-empty.
    ...Array.from({ length: seats * 5 }, (_, i) => object("forest", 200 + i, Math.floor(i / 5), "Library")),
  ] : [];
  for (const o of objects) if (stack && o.id === 101) Object.assign(o, { name: STACK_SOURCE, base_name: STACK_SOURCE });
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
    stack: stack ? [{ id: 400, source_id: 101, controller: 0, kind: { type: "TriggeredAbility", data: { source_id: 101, ability: stackTrigger, source_name: STACK_SOURCE } } }] : [],
    // A standing yield makes the status row's "Auto-passing" chip render (it renders nothing without one).
    ...(yields ? { priority_yields: [{ player: 0, target: { ThisObject: { source_id: 101, incarnation: null } } }] } : {}),
    exile: [], command_zone: [], next_object_id: 500,
    priority_player: 0, priority_passes: [],
    waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

type Observation = Window & { passCompleted: string[]; passPending: number };

/** Records which typed actions the engine worker has completed, and how many requests are still in flight (as stackReview.spec.ts does). */
async function observeEngine(page: Page) {
  await page.addInitScript(() => {
    const seen = window as unknown as Observation;
    seen.passCompleted = [];
    seen.passPending = 0;
    type Reply = { id?: number; type?: string; data?: { kind?: string; outcome?: { status?: string } } };
    type Request = { id?: number; type?: string; request?: { command?: { kind: string; action?: { type?: string } } } };
    const workers = new WeakMap<Worker, Map<number, string | null>>();
    const send = Worker.prototype.postMessage as (...args: unknown[]) => void;
    Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
      send.apply(this, args);
      const request = args[0] as Request | null;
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

async function load(page: Page, st: unknown, language = "en", fullControl = false, speed = 0) {
  await page.route("**/card-data.json", (r) => r.fulfill({ json: database }));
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
  await page.getByRole("textbox").fill(JSON.stringify(st));
  await page.getByRole("button", { name: menu.loadState.load, exact: true }).click();
  await page.getByTestId("player-area-0").waitFor();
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
    test(`after the viewer really passes (${seats} seats) Pass turn and Waiting are disabled`, async ({ page }) => {
      await load(page, state(seats, "PreCombatMain", { populated: true }));
      await page.getByRole("button", { name: "Go to Combat", exact: true }).click();
      await expect(page.getByRole("button", { name: "End turn", exact: true })).toBeDisabled();
      await expect(page.getByRole("button", { name: "Waiting", exact: true })).toBeDisabled();
      await expect(page.getByRole("button", { name: "Go to Combat", exact: true })).toHaveCount(0);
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
      await load(page, state(seats, "PreCombatMain", { populated: true, active: 1 }), "en", true);
      const panel = page.locator("[data-action-button-panel]");
      await expect(panel.getByRole("button", { name: "End turn", exact: true })).toBeEnabled();
      await expect(panel.getByRole("button", { name: "Go to Combat", exact: true })).toHaveCount(0);
      await panel.getByRole("button", { name: "Pass Priority", exact: true }).click();
      await expect(panel.getByRole("button", { name: "Waiting", exact: true })).toBeDisabled();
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
    test(`on ${turn}, only one label is readable at a time`, async ({ page }) => {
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
          for (const [i, a] of labels.entries()) for (const b of labels.slice(i + 1)) {
            if (a.text !== b.text && a.box.left < b.box.right && b.box.left < a.box.right && a.box.top < b.box.bottom && b.box.top < a.box.bottom) {
              seen.overlaps.push(`"${a.text}" ${a.opacity.toFixed(2)} over "${b.text}" ${b.opacity.toFixed(2)}`);
            }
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

  const offerState = (count: number) => {
    const base = state(4, "PreCombatMain", { populated: true, active: 1, stack: true });
    const colors = ["White", "Red"];
    const sources = Array.from({ length: count }, (_, i) => ({
      ...object("grizzly bears", 150 + i, 0, "Battlefield"),
      name: `Offer ${i + 1}`, base_name: `Offer ${i + 1}`, tapped: true,
    }));
    return {
      ...base,
      objects: { ...base.objects, ...Object.fromEntries(sources.map((source) => [source.id, source])) },
      battlefield: [...base.battlefield, ...sources.map((source) => source.id)],
      players: base.players.map((player: Record<string, unknown>, seat: number) => seat === 0 ? {
        ...player,
        mana_pool: { mana: sources.map((_, i) => ({ color: colors[i % 2], source_id: 0, pip_id: i + 1, snow: false, restrictions: [] })) },
      } : player),
      transient_continuous_effects: sources.map((source, i) => ({
        id: i + 1, source_id: source.id, source_name: `Offer ${i + 1}`, controller: 0,
        timestamp: source.timestamp, duration: "UntilHostLeavesPlay",
        affected: { type: "SpecificObject", id: source.id },
        affected_recipient: { object_id: source.id, incarnation: 0 },
        modifications: [],
        end_permission: { group: i + 1, cost: { type: "Cost", generic: 0, shards: [colors[i % 2]] } },
      })),
      next_continuous_effect_id: count + 1,
      next_end_effect_group_id: count + 1,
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
    test(`interrupting a crossfade in the ${half} half keeps one picture per place and one readable label`, async ({ page }) => {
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
          for (const [i, a] of labels.entries()) for (const b of labels.slice(i + 1)) {
            if (a.text !== b.text && a.box.left < b.box.right && b.box.left < a.box.right && a.box.top < b.box.bottom && b.box.top < a.box.bottom) {
              seen.overlaps.push(`"${a.text}" ${a.opacity.toFixed(2)} over "${b.text}" ${b.opacity.toFixed(2)}`);
            }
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

  test("fading offer pictures stay inside a scrolled offers list and hidden rows do not appear", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 600 });
    await load(page, offerState(6), "en", true, 4);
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
});

// Every language's words in the real buttons at main's corner sizes, with a mouse and on touch: each label takes two
// lines at most, and neither row grows. The words are written into the shipped buttons, so they are measured in their font.
for (const [width, height, touch] of [[1024, 768, false], [820, 1180, true]] as const) {
  test.describe(`every language in the corner buttons, ${width}x${height}`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch, isMobile: touch });

    test("no label needs a third line", async ({ page }) => {
      await load(page, state(4, "PreCombatMain", { populated: true, active: 1, stack: true }), "en", true);
      const panel = page.locator("[data-action-button-panel]");
      await expect(panel.getByRole("button", { name: "Resolve all", exact: true })).toBeEnabled();
      const rows: [string, string, string, string][] = [];
      for (const language of ["en", "de", "es", "fr", "it", "ja", "pl", "pt", "zh"]) {
        const { advance, actionButton } = game(language);
        const main = [advance.passPriority, advance.toNextTurn, actionButton.resolve, actionButton.endTurn, ...Object.values<string>(advance.goTo)];
        for (const left of [actionButton.endTurn, actionButton.stopPassing]) rows.push([language, main.shift() ?? advance.passPriority, left, actionButton.resolveAll]);
        for (const name of main) rows.push([language, name, actionButton.endTurn, actionButton.resolveAll]);
      }
      const found = await panel.evaluate((root, rows) => {
        const main = root.querySelector<HTMLElement>("[data-corner-slot=main]")!;
        const [left, right] = Array.from(root.querySelectorAll<HTMLElement>(".corner-action-secondary > button"));
        const label = (button: HTMLElement) => button.querySelector<HTMLElement>("[data-corner-label]")!;
        const lines = (el: HTMLElement) => Math.round(el.getBoundingClientRect().height / parseFloat(getComputedStyle(el).lineHeight));
        const heights = () => [main, left, right].map((b) => Math.round(b.getBoundingClientRect().height));
        const rest = heights();
        return rows.map(([language, m, l, r]) => {
          label(main).textContent = m; label(left).textContent = l; label(right).textContent = r;
          return { language, labels: [m, l, r], lines: [main, left, right].map((b) => lines(label(b))), grew: heights().some((h, i) => h !== rest[i]) };
        }).filter((row) => row.grew || row.lines.some((n) => n > 2));
      }, rows);
      expect(found).toEqual([]);
    });
  });
}

// The 768px portrait rail, with the longest of the new words: every label stays whole, inside its button, and off its
// neighbours. The panel reaching the hand row there is main's layout, in every language (see expectCleanPanel).
test.describe("another player's turn, 768px", () => {
  test.use({ viewport: { width: 768, height: 1024 } });

  for (const language of ["de", "pl"]) {
    test(`${language}: Pass Priority, End turn and Resolve all fit over a stack`, async ({ page }) => {
      const { advance, actionButton } = game(language);
      await load(page, state(4, "PreCombatMain", { populated: true, active: 1, stack: true }), language, true);
      await expect(page.locator("[data-action-button-panel]").getByRole("button", { name: advance.passPriority, exact: true })).toBeEnabled();
      const measured = await measureCornerPanel(page);
      expect(measured.rows.flatMap((row) => row.buttons.map((button) => button.text))).toEqual([advance.passPriority, actionButton.endTurn, actionButton.resolveAll]);
      expectCleanPanel(measured, { touch: false, handRow: false });
    });
  }
});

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
