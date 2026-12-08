// The pass buttons read the engine's published `derived.pass_destination` through the shipped Load Game State UI and the
// real WASM adapter: the destination below is computed by the engine, not injected. States carry the seat count in
// `format_config`, and a populated hand and board; the "already passed" state is reached by a real pass.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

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

async function load(page: Page, st: unknown, language = "en", fullControl = false) {
  await page.route("**/card-data.json", (r) => r.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (r) => r.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (r) => r.fulfill({ json: {} }));
  await page.addInitScript(({ language, fullControl }) => localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: {
    language, multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier: 0, masterVolume: 0, sfxVolume: 0,
    musicVolume: 0, cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false,
    ...(fullControl ? { priorityPassingMode: "FullControl" } : {}) } })), { language, fullControl });
  await page.goto("/");
  // The load dialog is localized too, so its labels come from the same catalog.
  const menu = read(`../src/i18n/locales/${language}/menu.json`);
  await page.getByRole("button", { name: menu.home.load.title, exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(st));
  await page.getByRole("button", { name: menu.loadState.load, exact: true }).click();
  await page.getByTestId("player-area-0").waitFor();
}

/** Visible controls, the log panel, the status row and line, and the hand cards that intersect either pass button; empty when nothing overlaps. */
async function overlapsWithPassButtons(page: Page, passTexts: string[], logLabel: string) {
  // PROBE_DROP (button | log | row | status | hand) removes one neighbour class from the probe, to show by a red run that
  // the per-class "seen" assertions below catch a selector that stops matching. Unset in every normal run.
  const drop = process.env.PROBE_DROP ?? "";
  return page.evaluate(({ passTexts, logLabel, drop }) => {
    const visible = (el: Element) => { const r = el.getBoundingClientRect(); const cs = getComputedStyle(el); return r.width > 0 && r.height > 0 && cs.visibility !== "hidden" && cs.display !== "none"; };
    const buttons = Array.from(document.querySelectorAll("button")).filter(visible);
    const passes = buttons.filter((b) => passTexts.includes((b.textContent ?? "").trim()));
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
  }, { passTexts, logLabel, drop });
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
  test("every published step name fits the pass buttons across seat setups", async ({ page }) => {
    for (const [index, [phase, label, seats, populated]] of ([
      ["Upkeep", "Draw", 2, false],
      ["PreCombatMain", "Begin Combat", 3, false],
      ["PostCombatMain", "End Step", 2, false],
      ["End", "Next Turn", 2, false],
      ["PreCombatMain", "Begin Combat", 4, true],
    ] as const).entries()) {
      await test.step(`${phase}, ${seats} seats${populated ? ", populated hand and board" : ""}: names the step the engine publishes`, async () => {
        if (index === 0) await load(page, state(seats, phase, { populated }));
        else {
          await page.getByRole("button", { name: "Game menu", exact: true }).click();
          await page.getByRole("button", { name: "Main Menu", exact: true }).click();
          await page.getByRole("button", { name: "Load Game State", exact: true }).click();
          await page.getByRole("textbox").fill(JSON.stringify(state(seats, phase, { populated })));
          await page.getByRole("button", { name: "Load", exact: true }).click();
          await expect(page.getByTestId("player-area-0")).toBeVisible();
        }
        await expect(page.getByRole("button", { name: label, exact: true })).toBeEnabled();
        await expect(page.getByRole("button", { name: "Pass turn", exact: true })).toBeEnabled();
        expect(await noOverflow(page)).toBe(true);
      });
    }
  });

  // Display check after a real pass: the viewer presses the engine's own pass, the engine moves priority, and the projection
  // the viewer then receives disables Pass turn. Nothing here is a hand-written priority_passes value. This is NOT a guard
  // for the Space gate; that is guarded by the unit tests in useKeyboardShortcuts.enterAutoPass.test.tsx.
  for (const seats of [3]) {
    test(`after the viewer really passes (${seats} seats) Pass turn is disabled and the main button is gone`, async ({ page }) => {
      await load(page, state(seats, "PreCombatMain", { populated: true }));
      await page.getByRole("button", { name: "Begin Combat", exact: true }).click();
      await expect(page.getByRole("button", { name: "Pass turn", exact: true })).toBeDisabled();
      await expect(page.getByRole("button", { name: "Begin Combat", exact: true })).toHaveCount(0);
      expect(await noOverflow(page)).toBe(true);
    });
  }
});

for (const language of ["en", "de", "fr", "ja"] as const) {
  test(`${language}: with a populated hand, a standing yield and the log open, nothing overlaps the pass buttons at every viewport`, async ({ page }) => {
    const viewports = VIEWPORTS.filter((viewport) => (viewport.locales as readonly string[]).includes(language));
    await page.setViewportSize({ width: viewports[0].width, height: viewports[0].height });
    const strings = game(language);
    const common = read(`../src/i18n/locales/${language}/common.json`);
    await load(page, state(3, "PreCombatMain", { populated: true, yields: true }), language);
    for (const viewport of viewports) {
      await test.step(`${language}, ${viewport.width}x${viewport.height}`, async () => {
        await page.setViewportSize({ width: viewport.width, height: viewport.height });
        const main = strings.phaseName.BeginCombat;
        const secondary = strings.actionButton.pass;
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
        await expect.poll(async () => {
          const result = await overlapsWithPassButtons(page, [main, secondary], logLabel);
          return result.found.length === 0 && result.seen.hand > 0 && result.seen.status > 0
            && (viewport.width < 1440 || result.seen.row > 0);
        }).toBe(true);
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
        }, [...Object.values<string>(strings.phaseName), strings.advance.passPriority, strings.advance.toNextTurn]);
        await mainButton.evaluate((el, text) => {
          const leaf = Array.from(el.querySelectorAll("*")).reverse().find((n) => n.children.length === 0 && n.textContent?.trim() === el.textContent?.trim());
          (leaf ?? el).textContent = text;
        }, longest);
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
        // Undo only the test's text substitution before measuring another size.
        await page.getByRole("button", { name: longest, exact: true }).evaluate((el, text) => {
          const leaf = Array.from(el.querySelectorAll("*")).reverse().find((n) => n.children.length === 0 && n.textContent?.trim() === el.textContent?.trim());
          (leaf ?? el).textContent = text;
        }, main);
      });
    }
  });
}

test("a held stack object: Resolve and Resolve All do not overlap their neighbours", async ({ page }) => {
  await page.setViewportSize({ width: VIEWPORTS[0].width, height: VIEWPORTS[0].height });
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
