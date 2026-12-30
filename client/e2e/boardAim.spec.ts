// The page callbacks run in the browser; the Node project has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Browser, type Page } from "@playwright/test";

// Load the same combat offer through the real WASM engine for both input methods.
type Json = Record<string, unknown>;
const contract = <T>(name: string): T => JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8"));
const { data: { state: nativeState } } = contract<{ data: { state: Json } }>("state_update.json");
const nativePlayer = (nativeState.players as Json[])[0];
const nativeObject = contract<Json>("game_object.json");
const fixtureCard = (key: string) => {
  const line = readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8")
    .split("\n").find((entry) => entry.startsWith(`{"key":"${key}"`));
  if (!line) throw new Error(`no fixture card ${key}`);
  const { card }: { card: Json } = JSON.parse(line);
  return card;
};

const BRIGADE = 100; // can block two
const BEARS = 101; // can block one
const LIONS = 200;
const GUIDE = 201;
const CONFIDANT = 202;
const ANGEL = 203;
const ELF = 204;
const BOARD = { [BRIGADE]: "foriysian brigade", [BEARS]: "grizzly bears", [LIONS]: "savannah lions", [GUIDE]: "goblin guide", [CONFIDANT]: "dark confidant" };
const SCENARIOS = {
  flying: { [BEARS]: "grizzly bears", [LIONS]: "savannah lions", [ANGEL]: "serra angel" },
  required: { [BEARS]: "grizzly bears", [LIONS]: "savannah lions", [ELF]: "taunting elf" },
};

function blockState(scenario?: keyof typeof SCENARIOS) {
  const database: Record<string, Json> = {};
  const stat = (value: unknown) => value && typeof value === "object" && "value" in value
    && typeof value.value === "number" ? value.value : null;
  const objects = Object.entries(scenario ? SCENARIOS[scenario] : BOARD).map(([key, name]) => {
    const id = Number(key);
    const card = (database[name] ??= fixtureCard(name));
    const owner = id < 200 ? 0 : 1;
    const color = (card.color_identity as string[] | undefined) ?? [];
    return {
      ...nativeObject, id, card_id: id, owner, controller: owner, zone: "Battlefield", name: card.name, base_name: card.name,
      card_types: card.card_type, base_card_types: card.card_type, mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
      power: stat(card.power), base_power: stat(card.power), toughness: stat(card.toughness), base_toughness: stat(card.toughness),
      loyalty: null, base_loyalty: null, color, base_color: color, keywords: card.keywords ?? [], base_keywords: card.keywords ?? [],
      abilities: card.abilities ?? [], base_abilities: card.abilities ?? [], trigger_definitions: [], base_trigger_definitions: [],
      static_definitions: card.static_abilities ?? [], base_static_definitions: card.static_abilities ?? [],
      replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1, entered_battlefield_turn: 0,
      tapped: owner === 1 && id !== ANGEL,
    };
  });
  const attackers = objects.filter(({ owner }) => owner === 1).map(({ id }) => id);
  const state = {
    ...nativeState,
    rng_seed: 1, turn_number: 3, active_player: 1, phase: scenario ? "DeclareAttackers" : "DeclareBlockers",
    players: [0, 1].map((id) => ({ ...nativePlayer, id, library: [], hand: [], graveyard: [] })),
    seat_order: [0, 1], objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.map(({ id }) => id), stack: [], exile: [], command_zone: [], next_object_id: 5000,
    priority_player: 0, priority_passes: scenario ? [1] : [], priority_passing_modes: { 0: "FullControl" },
    // One priority pass from the blockers step so WASM publishes the offer itself.
    waiting_for: scenario ? { type: "Priority", data: { player: 0 } } : { type: "DeclareBlockers", data: {
      player: 0, valid_blocker_ids: [BRIGADE, BEARS], valid_block_targets: { [BRIGADE]: attackers, [BEARS]: attackers },
      block_capacities: { [BRIGADE]: 2, [BEARS]: 1 }, block_draft_rooms: { [BRIGADE]: [2, 1], [BEARS]: [1] },
    } },
    combat: {
      attackers: attackers.map((object_id) => ({ object_id, defending_player: 0, attack_target: { type: "Player", data: 0 }, band_id: null })),
      blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [], pending_blocker_declaration_events: [],
      damage_assignments: {}, first_strike_done: false, damage_step_index: null, pending_damage: [], regular_damage_done: false,
    },
  };
  return { state, database };
}

interface Point { x: number; y: number }
interface BlockProbe { __blocks: number[][][] }

class Table {
  private constructor(readonly page: Page) {}

  static async open(browser: Browser, { motion = false, scenario, hasTouch = false }: {
    motion?: boolean; scenario?: keyof typeof SCENARIOS; hasTouch?: boolean;
  } = {}) {
    const { state, database } = blockState(scenario);
    const context = await browser.newContext({
      baseURL: test.info().project.use.baseURL, serviceWorkers: "block", viewport: { width: 1920, height: 1080 }, hasTouch,
      reducedMotion: motion ? "no-preference" : "reduce",
    });
    const page = await context.newPage();
    await page.addInitScript((motion) => {
      const view = window as unknown as Window & BlockProbe;
      view.__blocks = [];
      // Observe what the engine accepted, not just what the client asked for.
      const readBlocks = (value: unknown, depth = 0) => {
        if (depth > 12 || value === null || typeof value !== "object") return;
        if (Array.isArray(value)) {
          for (const item of value) readBlocks(item, depth + 1);
          return;
        }
        const record = value as Record<string, unknown>;
        if (record.type === "BlockersDeclared") {
          const data = record.data as { assignments?: unknown } | undefined;
          if (Array.isArray(data?.assignments)) {
            view.__blocks.push(data.assignments.map(([blocker, attacker]: number[]) => [blocker, attacker]));
          }
        }
        for (const [key, inner] of Object.entries(record)) {
          if (key !== "objects") readBlocks(inner, depth + 1);
        }
      };
      const NativeWorker = window.Worker;
      window.Worker = class extends NativeWorker {
        constructor(url: string | URL, options?: WorkerOptions) {
          super(url, options);
          this.addEventListener("message", (event: MessageEvent) => readBlocks(event.data));
        }
      };
      localStorage.setItem("phase-preferences", JSON.stringify({ version: 43, state: {
        language: "en", cardSize: "medium", multiplayerBoardLayout: "focused", multiplayerSplitLayoutNudgeDismissed: true,
        dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
        animationSpeedMultiplier: motion ? 1 : 0, masterVolume: 0, sfxVolume: 0, musicVolume: 0, battlefieldCardDisplay: "art_crop", tapRotation: "mtga",
        logPanelLastChoice: "closed", cardPreviewMode: "shift", boardBackground: "none", nativeEngineEnabled: false, priorityPassingMode: "FullControl",
      } }));
    }, motion);
    await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
    await page.route("**/scryfall-*.json", (route) => route.fulfill({ json: {} }));
    await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
    await page.goto("/");
    await page.getByRole("button", { name: "Load Game State", exact: true }).click();
    await page.getByRole("textbox").fill(JSON.stringify(state));
    await page.getByRole("button", { name: "Load", exact: true }).click();
    await expect(page.locator(`[data-permanent-card="${BEARS}"]`).first()).toBeVisible();
    if (scenario) {
      await page.getByRole("button", { name: /^(Pass Priority|Go to Blockers)$/ }).click();
      await expect(page.getByRole("button", { name: "Block with None", exact: true })).toBeEnabled();
    }
    return new Table(page);
  }

  /** A free spot on the card once it has stopped moving. Safe only before a press. */
  async card(id: number) {
    const target = this.page.locator(`[data-permanent-card="${id}"]`).first();
    await expect(target).toBeVisible();
    const free = () => target.evaluate((element) => {
      const box = element.getBoundingClientRect();
      for (const [x, y] of [[0.5, 0.5], [0.5, 0.15], [0.2, 0.5]]) {
        const hit = document.elementFromPoint(box.left + box.width * x, box.top + box.height * y);
        if (hit && element.contains(hit)) return { x: box.width * x, y: box.height * y };
      }
      return null;
    });
    await expect.poll(free, { message: `a free spot on card ${id}` }).not.toBeNull();
    const position = (await free())!;
    await target.click({ trial: true, position });
    const box = await target.boundingBox();
    if (!box) throw new Error(`card ${id} is not on screen`);
    return { x: box.x + position.x, y: box.y + position.y };
  }

  async click(id: number) {
    const { x, y } = await this.card(id);
    await this.page.mouse.click(x, y);
  }
  async aim(from: Point, to: Point) {
    await this.page.mouse.move(from.x, from.y);
    await this.page.mouse.down();
    await this.page.mouse.move(to.x, to.y, { steps: 12 });
  }
  lift() { return this.page.mouse.up(); }
  async drag(from: number, to: Point) {
    await this.aim(await this.card(from), to);
    await this.lift();
  }
  arrow(key: string) { return this.page.locator(`[data-arrow-key="${key}"]`); }
  confirm(count: number) { return this.page.getByRole("button", { name: `Confirm Blockers (${count})`, exact: true }); }
  async committedBlocks() {
    const declarations = await this.page.evaluate(() => {
      const view = window as unknown as Window & BlockProbe;
      return view.__blocks;
    });
    return declarations.map((pairs) => pairs.sort(([blockerA, attackerA], [blockerB, attackerB]) => blockerA - blockerB || attackerA - attackerB));
  }
  close() { return this.page.context().close(); }
}

test("blocks made by mouse drags are the blocks made by clicks", async ({ browser }) => {
  const expected = [[[BRIGADE, LIONS], [BRIGADE, GUIDE], [BEARS, CONFIDANT]]];
  const byClick = await Table.open(browser);
  try {
    for (const id of [BRIGADE, LIONS, GUIDE, BEARS, CONFIDANT]) await byClick.click(id);
    expect(await byClick.committedBlocks()).toEqual([]);
    await byClick.confirm(3).click();
    await expect.poll(() => byClick.committedBlocks()).toEqual(expected);
  } finally {
    await byClick.close();
  }

  const byDrag = await Table.open(browser);
  try {
    await byDrag.drag(BRIGADE, await byDrag.card(LIONS));
    await expect(byDrag.confirm(1)).toBeVisible();
    await byDrag.drag(BRIGADE, await byDrag.card(GUIDE));
    await expect(byDrag.confirm(2)).toBeVisible();
    await expect(byDrag.arrow(`${BRIGADE}:${LIONS}`)).toBeVisible();
    await expect(byDrag.arrow(`${BRIGADE}:${GUIDE}`)).toBeVisible();
    await byDrag.drag(BEARS, await byDrag.card(CONFIDANT));
    await expect(byDrag.confirm(3)).toBeVisible();
    await expect(byDrag.arrow(`${BEARS}:${CONFIDANT}`)).toBeVisible();
    expect(await byDrag.committedBlocks()).toEqual([]);
    await byDrag.confirm(3).click();
    await expect.poll(() => byDrag.committedBlocks()).toEqual(expected);
    await expect(byDrag.page.getByRole("button", { name: /^Confirm Blockers/ })).toHaveCount(0);
  } finally {
    await byDrag.close();
  }
});

test("a drag only adds blocks from the engine's offer", async ({ browser }) => {
  const table = await Table.open(browser, { scenario: "flying" });
  const { page } = table;
  try {
    const bears = await table.card(BEARS);
    const lions = await table.card(LIONS);
    const angel = await table.card(ANGEL);
    const marked = (id: number) => page.locator(`[data-permanent-card="${id}"] > [data-card-affordance-highlight][class*="ring-lime-300"]`);
    await table.aim(bears, angel);
    await expect(marked(LIONS)).toHaveCount(1);
    await expect(marked(ANGEL)).toHaveCount(0);
    await table.lift();
    await expect(table.arrow(`${BEARS}:${ANGEL}`)).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Block with None", exact: true })).toBeVisible();
    await table.drag(BEARS, lions);
    await expect(table.confirm(1)).toBeVisible();
    expect(await table.committedBlocks()).toEqual([]);
    await table.confirm(1).click();
    await expect.poll(() => table.committedBlocks()).toEqual([[[BEARS, LIONS]]]);
  } finally {
    await table.close();
  }
});

test("dragging a full blocker keeps its required block", async ({ browser }) => {
  const table = await Table.open(browser, { scenario: "required" });
  try {
    await table.drag(BEARS, await table.card(ELF));
    await expect(table.confirm(1)).toBeVisible();
    await table.aim(await table.card(BEARS), await table.card(LIONS));
    await expect(table.arrow("aim")).toHaveCount(0);
    await table.lift();
    await expect(table.arrow(`${BEARS}:${LIONS}`)).toHaveCount(0);
    await expect(table.arrow(`${BEARS}:${ELF}`)).toBeVisible();
    await table.confirm(1).click();
    await expect.poll(() => table.committedBlocks()).toEqual([[[BEARS, ELF]]]);
  } finally {
    await table.close();
  }
});

test("a native corner control moving after a cached idle sample frees a stationary block aim before lift", async ({ browser }) => {
  const table = await Table.open(browser, { motion: true });
  const { page } = table;
  try {
    const control = page.getByRole("button", { name: "Block with None", exact: true });
    await expect(control).toBeEnabled();
    const from = await table.card(BEARS);
    const to = await table.card(LIONS);
    await table.aim(from, to);
    const line = table.arrow("aim").locator("[data-arrow-line]");
    await expect(line).toBeVisible();
    await expect(line).not.toHaveAttribute("stroke-dasharray", /\S/);
    expect(await page.evaluate(({ x, y }) => document.elementFromPoint(x, y)?.closest("[data-permanent-card]")
      ?.getAttribute("data-permanent-card"), to)).toBe(String(LIONS));

    // Let the real board sample idle, then start WAAPI motion and deliver a style
    // mutation in that same timeline frame. The control is still clear at the wake.
    // Native hit-testing, not injected hit results, decides when it crosses the pointer.
    const wake = await control.evaluate((button, { x, y }) => {
      if (!(button instanceof HTMLButtonElement)) throw new Error("Expected the corner action to be a button");
      const native = document.getAnimations;
      const nativeUnobserve = ResizeObserver.prototype.unobserve;
      const { promise, resolve, reject } = Promise.withResolvers<{ sameFrame: boolean; clear: boolean }>();
      let fromOverlayTick = false;
      let restored = false;
      let timeout = 0;
      const restore = () => {
        if (restored) return;
        restored = true;
        document.getAnimations = native;
        ResizeObserver.prototype.unobserve = nativeUnobserve;
        window.clearTimeout(timeout);
      };
      timeout = window.setTimeout(() => {
        restore();
        reject(new Error("The arrow overlay did not take an idle motion sample"));
      }, 2000);
      // ArrowStage.tick unobserves the document element just before rest() calls the cached reader.
      ResizeObserver.prototype.unobserve = function (this: ResizeObserver, target: Element) {
        nativeUnobserve.call(this, target);
        if (target === document.documentElement) {
          fromOverlayTick = true;
          queueMicrotask(() => { fromOverlayTick = false; });
        }
      };
      document.getAnimations = function () {
        if (!fromOverlayTick) return native.call(document);
        const animations = native.call(document);
        if (animations.some((animation) => {
          const end = animation.effect?.getComputedTiming().endTime;
          const target = (animation.effect as KeyframeEffect | null)?.target;
          return animation.playState === "running" && typeof end === "number" && Number.isFinite(end)
            && !(target instanceof Element && target.closest("[data-arrow-overlay]"));
        })) return animations;
        const idleAt = document.timeline.currentTime;
        restore();
        queueMicrotask(() => {
          const box = button.getBoundingClientRect();
          const dx = (x - box.left - box.width / 2) * button.offsetWidth / box.width;
          const dy = (y - box.top - box.height / 2) * button.offsetHeight / box.height;
          button.animate(
            [{ translate: "0px 0px" }, { translate: `${dx}px ${dy}px`, offset: 0.7 }, { translate: `${dx}px ${dy}px` }],
            { duration: 1000, fill: "forwards" },
          );
          button.style.setProperty("--aim-witness-wake", "moving");
          queueMicrotask(() => resolve({
            sameFrame: typeof idleAt === "number" && idleAt === document.timeline.currentTime,
            clear: !button.contains(document.elementFromPoint(x, y)),
          }));
        });
        return animations;
      };
      button.style.setProperty("--aim-witness-wake", "idle");
      return promise;
    }, to);
    expect(wake).toEqual({ sameFrame: true, clear: true });
    await expect.poll(() => control.evaluate((button, { x, y }) => button.contains(document.elementFromPoint(x, y)), to),
      { message: "the moving action control reaches the held pointer" }).toBe(true);
    await expect(line).toHaveAttribute("stroke-dasharray", /\S/);
    await table.lift();
    await expect(table.arrow(`${BEARS}:${LIONS}`)).toHaveCount(0);
    await expect(control).toBeVisible();
    expect(await table.committedBlocks()).toEqual([]);
  } finally {
    await table.close();
  }
});

test("the painted blocker note blocks a mouse drop but not a touch tap", async ({ browser }) => {
  const table = await Table.open(browser, { hasTouch: true });
  const { page } = table;
  try {
    const prompt = page.locator("[data-block-prompt]");
    const target = page.locator(`[data-permanent-card="${LIONS}"]`);
    await expect(target).toBeVisible();
    await table.click(BEARS);
    await expect(prompt).toBeVisible();
    await expect(prompt).toHaveCSS("pointer-events", "none");
    await page.evaluate(async () => {
      const { promise, resolve } = Promise.withResolvers<void>();
      requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
      await promise;
    });

    // Put the actual rail's note over the lower part of Lions without covering it with the panel below.
    const placed = await page.evaluate(async (lions) => {
      const prompt = document.querySelector<HTMLElement>("[data-block-prompt]");
      const rail = prompt?.closest<HTMLElement>('[data-flex-zone="actionRail"]');
      const panel = document.querySelector<HTMLElement>("[data-action-button-panel]");
      const card = document.querySelector<HTMLElement>(`[data-permanent-card="${lions}"]`);
      if (!prompt || !rail || !panel || !card) throw new Error("the block note, rail, action panel and attacking card must be mounted");
      let railZoom = 1;
      for (let node: Element | null = rail; node; node = node.parentElement) {
        railZoom *= Number(getComputedStyle(node).zoom) || 1;
      }
      let movedX = 0;
      let movedY = 0;
      let fixX = true;
      let fixY = true;
      for (let pass = 0; pass < 16; pass++) {
        const p = prompt.getBoundingClientRect();
        const t = card.getBoundingClientRect();
        const dx = fixX ? ((t.left + t.right) / 2 - (p.left + p.right) / 2) / railZoom : 0;
        const dy = fixY ? (t.bottom + 4 - p.bottom) / railZoom : 0;
        if (Math.abs(dx) < 0.25 && Math.abs(dy) < 0.25) break;
        movedX += dx;
        movedY += dy;
        rail.style.setProperty("translate", `${movedX}px ${movedY}px`);
        const { promise, resolve } = Promise.withResolvers<void>();
        requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
        await promise;
        const next = prompt.getBoundingClientRect();
        if (fixX && Math.abs((t.left + t.right) / 2 - (next.left + next.right) / 2) >= 0.5 && Math.abs(next.left - p.left) < 0.25) fixX = false;
        if (fixY && Math.abs(t.bottom + 4 - next.bottom) >= 0.5 && Math.abs(next.top - p.top) < 0.25) fixY = false;
      }
      const promptBox = prompt.getBoundingClientRect();
      const cardBox = card.getBoundingClientRect();
      const panelBox = panel.getBoundingClientRect();
      const inBox = (point: Point, box: DOMRect) =>
        point.x > box.left && point.x < box.right && point.y > box.top && point.y < box.bottom;
      const onCard = (top: Element | null) => !!top && card.contains(top)
        && top.closest("button, a, input, select, textarea, label, summary, [role=button], [data-owns-tap]") === null;
      const overlap = {
        left: Math.max(promptBox.left, cardBox.left), right: Math.min(promptBox.right, cardBox.right),
        top: Math.max(promptBox.top, cardBox.top), bottom: Math.min(promptBox.bottom, cardBox.bottom),
      };
      let covered: Point | null = null;
      for (let fy = 0.25; fy <= 0.75 && !covered; fy += 0.25) {
        for (let fx = 0.25; fx <= 0.75 && !covered; fx += 0.25) {
          const point = {
            x: overlap.left + (overlap.right - overlap.left) * fx,
            y: overlap.top + (overlap.bottom - overlap.top) * fy,
          };
          if (!inBox(point, promptBox) || !inBox(point, cardBox)) continue;
          if (onCard(document.elementFromPoint(point.x, point.y))) covered = point;
        }
      }
      let exposed: Point | null = null;
      for (let fy = 0.08; fy <= 0.92 && !exposed; fy += 0.08) {
        for (let fx = 0.15; fx <= 0.85 && !exposed; fx += 0.1) {
          const point = { x: cardBox.left + cardBox.width * fx, y: cardBox.top + cardBox.height * fy };
          if (inBox(point, promptBox) || inBox(point, panelBox)) continue;
          if (onCard(document.elementFromPoint(point.x, point.y))) exposed = point;
        }
      }
      if (!covered || !exposed) {
        throw new Error(`the attacker needs a covered and an exposed point: prompt=${JSON.stringify(promptBox.toJSON())} card=${JSON.stringify(cardBox.toJSON())} panel=${JSON.stringify(panelBox.toJSON())}`);
      }
      return {
        covered, exposed,
        panelClear: !(panelBox.left < cardBox.right && panelBox.right > cardBox.left && panelBox.top < cardBox.bottom && panelBox.bottom > cardBox.top),
      };
    }, LIONS);
    expect(placed.panelClear, "the separate action panel stays clear of the attacker").toBe(true);

    const line = table.arrow("aim").locator("[data-arrow-line]");
    const confirm = page.getByRole("button", { name: /^Confirm Blockers/ });
    const staged = table.arrow(`${BEARS}:${LIONS}`);
    const hitCard = ({ x, y }: Point) => page.evaluate(({ x, y }) =>
      document.elementFromPoint(x, y)?.closest("[data-permanent-card]")?.getAttribute("data-permanent-card"), { x, y });

    // Ordinary clicks go through the paint outside an aim. Toggle the same block on and off.
    await page.mouse.click(placed.covered.x, placed.covered.y);
    await expect(table.confirm(1)).toBeVisible();
    await expect(staged).toHaveCount(1);
    await page.mouse.click(placed.covered.x, placed.covered.y);
    await expect(confirm).toHaveCount(0);
    await expect(staged).toHaveCount(0);
    await expect(prompt).toBeVisible();

    const bears = await table.card(BEARS);
    await table.aim(bears, placed.exposed);
    await expect(line).toBeVisible();
    await expect(line).not.toHaveAttribute("stroke-dasharray", /\S/);
    await page.keyboard.press("Escape");
    await expect(table.arrow("aim")).toHaveCount(0);
    await table.lift();
    await expect(confirm).toHaveCount(0);
    await expect(staged).toHaveCount(0);

    // The painted note makes the mouse aim free even though hit-testing reaches the card.
    await page.mouse.move(bears.x, bears.y);
    await page.mouse.down();
    await page.mouse.move(placed.covered.x, placed.covered.y);
    await expect(line).toBeVisible();
    await expect(line).toHaveAttribute("stroke-dasharray", /\S/);
    expect(await hitCard(placed.covered)).toBe(String(LIONS));
    await page.mouse.up();
    await expect(confirm).toHaveCount(0);
    await expect(staged).toHaveCount(0);
    await expect(prompt).toHaveCSS("pointer-events", "none");

    // A first move immediately followed by a lift also stages nothing.
    await page.mouse.move(bears.x, bears.y);
    await page.mouse.down();
    await page.mouse.move(placed.covered.x, placed.covered.y);
    await page.mouse.up();
    await expect(confirm).toHaveCount(0);
    await expect(staged).toHaveCount(0);
    await expect(prompt).toHaveCSS("pointer-events", "none");

    // A native tap goes to Lions even when it is the press that cancels the held mouse aim.
    await table.aim(bears, placed.exposed);
    await expect(line).toBeVisible();
    await page.touchscreen.tap(placed.covered.x, placed.covered.y);
    await expect(table.arrow("aim")).toHaveCount(0);
    await expect(table.confirm(1)).toBeVisible();
    await page.mouse.up();
    await expect(staged).toHaveCount(1);
    await page.mouse.click(placed.covered.x, placed.covered.y);
    await expect(staged).toHaveCount(0);

    await table.aim(bears, placed.exposed);
    await expect(line).toBeVisible();
    await expect(line).not.toHaveAttribute("stroke-dasharray", /\S/);
    await table.lift();
    await expect(table.confirm(1)).toBeVisible();
    await expect(staged).toHaveCount(1);
  } finally {
    await table.close();
  }
});

test("a miss, Escape or lost capture stages nothing, and resetting blocks holds the row only while aiming", async ({ browser }) => {
  const table = await Table.open(browser);
  const { page } = table;
  try {
    const bears = await table.card(BEARS);
    const lions = await table.card(LIONS);
    const bearsTile = page.locator(`[data-permanent-card="${BEARS}"]`);
    // table.card runs a trial click. Reading the position during aim must not move the mouse.
    const bearsX = async () => (await bearsTile.boundingBox())!.x;
    const initialX = await bearsX();
    const marked = (id: number) => page.locator(`[data-permanent-card="${id}"] > [data-card-affordance-highlight][class*="ring-lime-300"]`);
    const none = page.getByRole("button", { name: "Block with None", exact: true });

    await table.aim(bears, { x: bears.x + 200, y: bears.y + 10 });
    await expect(marked(LIONS)).toHaveCount(1);
    await table.lift();
    await expect(marked(LIONS)).toHaveCount(0);
    const preview = page.locator("[data-card-preview]");
    await page.mouse.move(bears.x, bears.y);
    await page.keyboard.down("Shift");
    await expect(preview).toBeVisible();
    await table.aim(bears, lions);
    await expect(preview).toHaveCount(0);
    await page.keyboard.press("Escape");
    await expect(marked(LIONS)).toHaveCount(0);
    await page.mouse.move(bears.x, bears.y);
    await table.lift();
    await expect(preview).toBeVisible();
    await page.keyboard.up("Shift");
    await expect(preview).toHaveCount(0);
    await expect(none).toBeVisible();
    // The cancelled lift did not pick the Bears: a click on Lions stages nothing.
    await table.click(LIONS);
    await expect(none).toBeVisible();

    await table.click(BEARS);
    await table.click(LIONS);
    await expect(table.confirm(1)).toBeVisible();
    const from = await table.card(BRIGADE);
    const to = await table.card(GUIDE);
    const byClick = await bearsX();
    expect(Math.abs(byClick - initialX)).toBeGreaterThan(1);
    const brigadeTile = page.locator(`[data-permanent-card="${BRIGADE}"]`);
    const press = await brigadeTile.evaluateHandle((tile) => {
      const probe = { id: null as number | null, clicks: [] as string[] };
      tile.addEventListener("gotpointercapture", (e) => { probe.id = (e as PointerEvent).pointerId; }, { once: true });
      window.addEventListener("click", (e) => { if (e.detail > 0) probe.clicks.push("native"); }, true);
      document.addEventListener("click", (e) => { if (e.detail > 0) probe.clicks.push("delivered"); }, true);
      return probe;
    });
    await table.aim(from, to);
    const aim = table.arrow("aim");
    const line = aim.locator("[data-arrow-line]");
    await expect(line).toBeVisible();
    await expect(line).not.toHaveAttribute("stroke-dasharray", /\S/);

    // Tab to Reset Blocks without moving or lifting the mouse. Scripted focus
    // alone leaves Enter with the game's shortcut after a pointer press.
    const reset = page.getByRole("button", { name: "Reset Blocks", exact: true });
    for (let presses = 0; presses < 60; presses++) {
      await page.keyboard.press("Tab");
      if (await reset.evaluate((button) => button === document.activeElement)) break;
    }
    await expect(reset).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(none).toBeVisible();
    await expect(table.arrow(`${BEARS}:${LIONS}`)).toHaveCount(0);
    await expect(marked(GUIDE)).toHaveCount(1);
    expect(await bearsX()).toBeCloseTo(byClick, 0);

    const { id } = await press.jsonValue();
    await brigadeTile.evaluate((tile, pointerId) => {
      if (pointerId === null || !tile.hasPointerCapture(pointerId)) throw new Error("Brigade did not capture the drag");
      tile.releasePointerCapture(pointerId);
    }, id);
    // A real pointer move processes the pending capture loss with the button down.
    await page.mouse.move(to.x + 1, to.y);
    await expect(aim).toHaveCount(0);
    await expect(marked(GUIDE)).toHaveCount(0);
    await expect.poll(bearsX).toBeCloseTo(initialX, 0);
    await table.lift();
    await expect(none).toBeVisible();
    await expect(table.arrow(`${BRIGADE}:${GUIDE}`)).toHaveCount(0);
    // The browser may send no click after a lost capture; if it does, the game must not see it.
    expect((await press.jsonValue()).clicks).not.toContain("delivered");
    await table.click(LIONS);
    await expect(none).toBeVisible();
    await table.click(BEARS);
    await table.click(LIONS);
    await expect(table.confirm(1)).toBeVisible();
  } finally {
    await table.close();
  }
});

test("a primary lift with the right button held cancels a block aim without picking the blocker", async ({ browser }) => {
  const table = await Table.open(browser);
  const { page } = table;
  try {
    const bears = await table.card(BEARS);
    const lions = await table.card(LIONS);
    const releases = await page.evaluateHandle(() => {
      const events: string[] = [];
      window.addEventListener("pointermove", (e) => {
        if (e.buttons === 2) events.push("primary lift");
      }, true);
      window.addEventListener("click", (e) => {
        if (e.button === 0) events.push("click");
      }, true);
      window.addEventListener("pointerup", (e) => {
        if (e.button === 2) events.push("secondary lift");
      }, true);
      return events;
    });
    await table.aim(bears, lions);
    await expect(table.arrow("aim")).toBeVisible();
    // Release on the pressed face, where a native left click would pick it.
    await page.mouse.move(bears.x, bears.y);
    await page.mouse.down({ button: "right" });
    await page.mouse.up({ button: "left" });
    await page.mouse.up({ button: "right" });
    expect(await releases.jsonValue()).toEqual(["primary lift", "click", "secondary lift"]);
    await expect(table.arrow("aim")).toHaveCount(0);
    await table.click(LIONS);
    await expect(page.getByRole("button", { name: "Block with None", exact: true })).toBeVisible();
    await table.click(BEARS);
    await table.click(LIONS);
    await expect(table.confirm(1)).toBeVisible();
  } finally {
    await table.close();
  }
});
