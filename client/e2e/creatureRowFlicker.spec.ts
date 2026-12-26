// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// A crowded board beside the action rail must settle without revisiting a layout it has left.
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
  "arcane signet": {
    name: "Arcane Signet", mana_cost: { type: "Cost", generic: 2, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "{T}: Add one mana of any color in your commander's color identity.", ...noAbilities,
  },
  "mind stone": {
    name: "Mind Stone", mana_cost: { type: "Cost", generic: 2, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "{T}: Add {C}.\n{1}, {T}, Sacrifice Mind Stone: Draw a card.", ...noAbilities,
  },
  "fellwar stone": {
    name: "Fellwar Stone", mana_cost: { type: "Cost", generic: 2, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "{T}: Add one mana of any color that a land an opponent controls could produce.", ...noAbilities,
  },
  "thought vessel": {
    name: "Thought Vessel", mana_cost: { type: "Cost", generic: 2, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "You have no maximum hand size.\n{T}: Add {C}.", ...noAbilities,
  },
  "prismatic lens": {
    name: "Prismatic Lens", mana_cost: { type: "Cost", generic: 2, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "{T}: Add {C}.\n{1}, {T}: Add one mana of any color.", ...noAbilities,
  },
  "commander's sphere": {
    name: "Commander's Sphere", mana_cost: { type: "Cost", generic: 3, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "{T}: Add one mana of any color in your commander's color identity.\nSacrifice Commander's Sphere: Draw a card.", ...noAbilities,
  },
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: { type: "Cost", generic: 1, shards: ["Green"] }, card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: { type: "Fixed", value: 2 }, toughness: { type: "Fixed", value: 2 }, loyalty: null, defense: null, oracle_text: null, ...noAbilities,
  },
  "isamaru, hound of konda": {
    name: "Isamaru, Hound of Konda", mana_cost: { type: "Cost", generic: 0, shards: ["White"] },
    card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Dog"] },
    power: { type: "Fixed", value: 2 }, toughness: { type: "Fixed", value: 2 }, loyalty: null, defense: null, oracle_text: null, ...noAbilities,
  },
};

/** Distinct artifact names give the support cards separate slots. */
const ARTIFACTS = ["sol ring", "arcane signet", "mind stone", "fellwar stone", "thought vessel", "prismatic lens", "commander's sphere"] as const;

function boardObject(id: number, owner: number, kind: "land" | "artifact" | "creature" | "commander",
  overrides: Record<string, unknown> = {}, artifact = 0) {
  const card = kind === "land" ? database.island
    : kind === "artifact" ? database[ARTIFACTS[artifact]]
    : kind === "commander" ? database["isamaru, hound of konda"]
    : database["grizzly bears"];
  const stat = kind === "land" || kind === "artifact" ? null : 2;
  const color = kind === "creature" ? ["Green"] : kind === "commander" ? ["White"] : [];
  return {
    ...nativeObjectDefaults, id, card_id: id, owner, controller: owner, zone: "Battlefield",
    name: card.name, base_name: card.name, card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost, power: stat, base_power: stat, toughness: stat, base_toughness: stat,
    loyalty: null, base_loyalty: null, color, base_color: color, keywords: [], base_keywords: [], abilities: [], base_abilities: [],
    trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
    replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1, entered_battlefield_turn: 0, ...overrides,
  };
}

type Seat = { lands: number; creatures: number; tokens: number; artifacts?: number; commander?: boolean };
/** The viewer's turn 5 before combat. */
function boardState(seats: Seat[]) {
  const objects: ReturnType<typeof boardObject>[] = [];
  const commanders: ReturnType<typeof boardObject>[] = [];
  seats.forEach(({ lands, creatures, tokens, artifacts = 0, commander = false }, seat) => {
    for (let i = 0; i < lands; i++) objects.push(boardObject(1000 + seat * 100 + i, seat, "land", { counters: { charge: i + 1 } }));
    for (let i = 0; i < creatures; i++) {
      // The engine shows each +1/+1 counter on the permanent's power and toughness; the printed base stays 2/2.
      const power = 2 + i + 1;
      objects.push(boardObject(1050 + seat * 100 + i, seat, "creature", { counters: { P1P1: i + 1 }, power, toughness: power }));
    }
    for (let i = 0; i < artifacts; i++) {
      objects.push(boardObject(1080 + seat * 100 + i, seat, "artifact", { counters: { charge: i + 1 } }, i));
    }
    if (commander) commanders.push(boardObject(1090 + seat * 100, seat, "commander", { zone: "Command", is_commander: true }));
    for (let i = 0; i < tokens; i++) objects.push(boardObject(3000 + seat * 100 + i, seat, "creature", { is_token: true }));
  });
  const hand = Array.from({ length: 5 }, (_, i) => ({ ...boardObject(5000 + i, 0, i % 2 ? "creature" : "land"), zone: "Hand" }));
  return {
    ...nativeDefaults, rng_seed: 1, turn_number: 5, active_player: 0, phase: "PreCombatMain",
    lands_played_this_turn: 0,
    players: seats.map((_, id) => {
      const library: number[] = [];
      return { ...nativePlayerDefaults, id, lands_played_this_turn: 0, library, hand: id === 0 ? hand.map((card) => card.id) : [], graveyard: [] };
    }),
    seat_order: seats.map((_, id) => id),
    objects: Object.fromEntries([...objects, ...hand, ...commanders].map((object) => [object.id, object])),
    battlefield: objects.map((object) => object.id), stack: [], exile: [], command_zone: commanders.map((object) => object.id), next_object_id: 9000,
    priority_player: 0, priority_passes: [], waiting_for: { type: "Priority", data: { player: 0 } }, priority_passing_modes: { 0: "FullControl" },
  };
}

const BOARD = (creatures: number): Seat[] => [{ lands: 11, creatures, tokens: 4, artifacts: 7, commander: true }, { lands: 3, creatures: 2, tokens: 0 }];

async function loadBoard(page: Page, state: BoardState, viewport: { width: number; height: number }, preferences: Record<string, unknown> = {}) {
  await page.setViewportSize(viewport);
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript((overrides) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", masterVolume: 0, sfxVolume: 0, musicVolume: 0, nativeEngineEnabled: false,
        priorityPassingMode: "FullControl", battlefieldCardDisplay: "art_crop", ...overrides,
      },
    }));
  }, preferences);
  await page.goto("/", { waitUntil: "domcontentloaded" });
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
}

const landscape = { width: 1920, height: 1080 };
const portrait = { width: 1024, height: 1366 };
const viewer = '[data-testid="player-area-0"]';
const creatureRow = `${viewer} [data-debug-label="Creatures"][data-rail-yield]`;
const railSelector = "[data-flex-zone='actionRail']";
const clearedRailStyle = "creature-row-flicker-clear-rail";
const creature = (id: number) => `${creatureRow} [data-permanent-card="${id}"]`;

test.describe.configure({ timeout: 40_000, retries: 0 });
test.use({ actionTimeout: 7000, navigationTimeout: 10_000 });

type BoardState = ReturnType<typeof boardState>;

async function prepareRestore(page: Page, state: BoardState) {
  await page.keyboard.press("Backquote");
  await page.getByPlaceholder("Paste GameState JSON...").fill(JSON.stringify(state));
}

function restore(page: Page) {
  return page.getByRole("button", { name: "Restore", exact: true }).dispatchEvent("click");
}

// Use the same editor and pointer drag as a player to park the actual controls over a card.
async function placeRailOver(page: Page, cardSelector: string, side: "left" | "right" = "right") {
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("tab", { name: "Visual", exact: true })
    .or(page.getByRole("button", { name: "Visual", exact: true })).click();
  await page.getByRole("button", { name: "Customize layout…", exact: true }).click();
  const done = page.getByRole("button", { name: "Done", exact: true });
  await expect(done).toBeVisible();
  const widget = page.locator(railSelector);
  const { grab, dx, dy } = await widget.evaluate((rail: HTMLElement, { cardSelector, side, viewer }) => {
    const faces = Array.from(document.querySelectorAll(cardSelector), (card) => card.getBoundingClientRect());
    const face = faces.filter(({ width, height }) => width > 0 && height > 0)
      .sort((first, second) => side === "left" ? first.left - second.left : second.right - first.right)[0];
    const panel = rail.querySelector(".corner-action-panel")!.getBoundingClientRect();
    if (!face || !panel.width || !panel.height) throw new Error("The rail panel and card must be painted");
    let x = (face.left + face.right - panel.left - panel.right) / 2;
    const y = (face.top + face.bottom - panel.top - panel.bottom) / 2;
    if (side === "left") {
      const area = document.querySelector(viewer)!.getBoundingClientRect();
      const box = rail.getBoundingClientRect();
      x = Math.max(area.left - box.left, Math.min(x, area.left + area.width / 2 - box.right));
      if (panel.right + x <= face.left || panel.left + x >= face.right) {
        throw new Error("The rail must overlap a card while parked on the left side of the board");
      }
    }
    const grab = [0.5, 0.25, 0.75].flatMap((column) => [0.25, 0.5, 0.75].map((line) => ({
      x: panel.left + panel.width * column, y: panel.top + panel.height * line,
    }))).find(({ x, y }) => {
      const hit = document.elementFromPoint(x, y);
      return hit && rail.contains(hit) && !hit.closest('[role="slider"][aria-label="Resize"]');
    });
    if (!grab) throw new Error("The rail must offer an exposed point to drag");
    return { grab, dx: x, dy: y };
  }, { cardSelector, side, viewer });
  await page.mouse.move(grab.x, grab.y);
  await page.mouse.down();
  try {
    for (let step = 1; step <= 10; step++) {
      await page.mouse.move(grab.x + dx * step / 10, grab.y + dy * step / 10);
      await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => resolve())));
    }
    await expect(widget).toHaveAttribute("data-widget-dragging", "", { timeout: 5000 });
  } finally {
    await page.mouse.up();
  }
  await expect(widget).not.toHaveAttribute("data-widget-dragging", "", { timeout: 5000 });
  await done.click();
  return page.evaluate(() => {
    const layout = JSON.parse(localStorage.getItem("phase-preferences")!).state.flexLayout;
    if (!layout?.widgets?.actionRail) throw new Error("The rail drag must save its placement");
    return layout as Record<string, unknown>;
  });
}

type Trigger =
  | { kind: "still" | "rail" }
  | { kind: "added" | "removed" | "draw"; selector: string };

type CardGeometry = {
  id: string;
  layoutWidth: number;
  box: [number, number, number, number];
};

type RowGeometry = {
  paddingLeft: string;
  paddingRight: string;
  cards: CardGeometry[];
};

type BoardFrame = {
  sinceMove: number | null;
  padded: boolean;
  railClear: boolean;
  lines: string;
  footprintWidths: number[];
  flightVisible: boolean;
  drawLanded: boolean;
};

type BoardWatch = {
  frames: BoardFrame[];
  rows: RowGeometry[];
  settled: boolean;
  aimedAtDrawnCard: boolean;
  changedAt: number | null;
  releasedAt: number | null;
};
type PageWatch = { done: Promise<BoardWatch>; startBudget: () => void };
// The product's 450 ms debounce leaves a margin for observing the two DOM changes.
const restoreHoldMs = 400;

/** Sample after the rendering callbacks, when temporary padding changes made by a measurement are over. */
function startBoardWatch(page: Page, trigger: Trigger, row = creatureRow) {
  return page.evaluate(({ trigger, viewer, row, railSelector, clearedRailStyle }) => {
    const area = document.querySelector<HTMLElement>(viewer);
    const rail = document.querySelector<HTMLElement>(railSelector);
    if (!area || !rail) throw new Error("The board and rail must be mounted");
    const lane = () => document.querySelector<HTMLElement>(row);
    const initialLane = lane();
    if (!initialLane || (trigger.kind !== "still" && !initialLane.hasAttribute("data-rail-padded"))) {
      throw new Error("The starting row must be present and have rail room before moving the rail");
    }
    const cardSelector = '[data-permanent-card="1050"]';
    const linesIn = (lane: HTMLElement) => {
      const cards = Array.from(lane.querySelectorAll<HTMLElement>("[data-permanent-card]"));
      const lines = new Map<number, string[]>();
      for (const card of cards) {
        // Layout offsets exclude gliding transforms.
        let top = 0;
        for (let node: HTMLElement | null = card; node && lane.contains(node); node = node.offsetParent as HTMLElement | null) {
          top += node.offsetTop;
        }
        const bottom = top + card.offsetHeight;
        const line = [...lines.keys()].find((key) => Math.abs(key - bottom) < 12) ?? bottom;
        const ids = lines.get(line) ?? [];
        ids.push(card.dataset.permanentCard!);
        lines.set(line, ids);
      }
      return [...lines.values()].map((line) => line.join(",")).join("|");
    };
    const roundedBox = ({ x, y, width, height }: DOMRect) => [x, y, width, height].map(Math.round);
    const frames: BoardFrame[] = [];
    let movedAt: number | null = null;
    let changedAt: number | null = null;
    let releasedAt: number | null = null;
    let flight: HTMLElement | undefined;
    let aimedAtDrawnCard = false;
    let rows: RowGeometry[] = [];
    const moveRail = () => {
      if (movedAt !== null) return;
      movedAt = performance.now();
      const { transform } = getComputedStyle(rail);
      // The editor clamps a released rail inside the board. These cases need the whole
      // rail clear of the seat as soon as the restore or draw is seen, including during a flight.
      // A stylesheet overrides Motion's inline transform; a class change wakes the footprint observer.
      const sheet = document.createElement("style");
      sheet.id = clearedRailStyle;
      sheet.textContent = `${railSelector} { transform: translateX(200vw) ${transform === "none" ? "" : transform} !important; }`;
      document.head.append(sheet);
      rail.classList.add(clearedRailStyle);
    };
    const visible = (element: HTMLElement) => {
      const style = getComputedStyle(element);
      return style.visibility === "visible" && style.display !== "none" && Number(style.opacity) > 0
        && element.offsetWidth > 0 && element.offsetHeight > 0;
    };
    const observer = new MutationObserver(() => {
      const time = performance.now();
      if (changedAt === null && (trigger.kind === "added" || trigger.kind === "removed")
        && (document.querySelector(trigger.selector) !== null) === (trigger.kind === "added")) {
        changedAt = time;
        moveRail();
      }
      const currentLane = lane();
      // Read the final DOM state for this batch. A measure can take and give room back within one task.
      if (changedAt !== null && currentLane && !currentLane.hasAttribute("data-rail-padded")) {
        releasedAt ??= time;
      }
    });
    if (trigger.kind === "added" || trigger.kind === "removed") {
      observer.observe(area, {
        subtree: true, childList: true, attributes: true,
        attributeFilter: ["data-grouped-ids", "data-permanent-card", "data-rail-padded"],
      });
    }

    // The footprint reads a card and every descendant in order. Match that batch so a layout
    // animation or another caller reading the card on its own cannot supply the width.
    const rect = Element.prototype.getBoundingClientRect;
    let footprintWidths: number[] = [];
    let footprint: { descendants: NodeListOf<Element>; index: number; width: number } | undefined;
    if (trigger.kind === "rail") {
      Element.prototype.getBoundingClientRect = function (this: Element) {
        if (footprint && this === footprint.descendants[footprint.index]) {
          if (++footprint.index === footprint.descendants.length) {
            footprintWidths.push(footprint.width);
            footprint = undefined;
          }
        } else {
          footprint = undefined;
          if (movedAt !== null && this instanceof HTMLElement && this.matches(cardSelector)
            && this.closest(row) && !this.closest("[data-rail-padded]")) {
            footprint = { descendants: this.querySelectorAll("*"), index: 0, width: this.offsetWidth };
          }
        }
        return rect.call(this);
      };
    }

    const channel = new MessageChannel();
    // Longer than the rail's deferred measure and the seat's delayed fit. Restart on each geometry change.
    const quietMs = 1100;
    let quietSince = performance.now();
    let quietFrames = 0;
    let previous = "";
    let request = 0;
    let startBudget: () => void = () => undefined;
    const done = new Promise<BoardWatch>((resolve) => {
      let timeout: number | undefined;
      let finished = false;
      const finish = (settled: boolean) => {
        finished = true;
        observer.disconnect();
        window.clearTimeout(timeout);
        cancelAnimationFrame(request);
        channel.port1.close();
        channel.port2.close();
        if (trigger.kind === "rail") Element.prototype.getBoundingClientRect = rect;
        resolve({ frames, rows, settled, aimedAtDrawnCard, changedAt, releasedAt });
      };
      startBudget = () => {
        if (!finished) timeout ??= window.setTimeout(() => finish(false), 12_000);
      };
      const sample = () => {
        const time = performance.now();
        const currentLane = lane();
        let flightVisible = false;
        let drawLanded = false;
        if (trigger.kind === "draw") {
          const visibleFlights = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-draw-flight]")).filter(visible);
          // This turn draws the only card in the library. Follow one visible projection through its
          // handoff, and confirm its live aim against the exact card's veiled destination.
          if (!flight && visibleFlights.length === 1) {
            [flight] = visibleFlights;
            moveRail();
          }
          flightVisible = flight !== undefined && visibleFlights.includes(flight);
          const target = document.querySelector<HTMLElement>(trigger.selector);
          if (flightVisible && target && !visible(target)) {
            const aim = flight?.getAttribute("data-draw-aim");
            if (aim) {
              const [x, y, width, height] = aim.split(",").map(Number);
              const box = rect.call(target);
              aimedAtDrawnCard ||= box.width > 0 && box.height > 0
                && Math.abs(x + width / 2 - (box.left + box.width / 2)) < 8
                && Math.abs(y + height / 2 - (box.top + box.height / 2)) < 8;
            }
          }
          drawLanded = aimedAtDrawnCard && target !== null && visible(target);
        }
        const sinceMove = movedAt === null ? null : performance.now() - movedAt;
        const padded = currentLane?.hasAttribute("data-rail-padded") ?? false;
        const railBox = rect.call(rail);
        const areaBox = rect.call(area);
        const railClear = railBox.width > 0 && railBox.left >= areaBox.right;
        const released = trigger.kind === "still" || (movedAt !== null && railClear && !padded
          && (trigger.kind !== "draw" || (drawLanded && !flightVisible)));
        // While a restore is pending, the recorder only consumes the room flags.
        const waitingForRestore = (trigger.kind === "added" || trigger.kind === "removed") && !released;
        const geometry = waitingForRestore ? [] : Array.from(area.querySelectorAll<HTMLElement>("[data-rail-yield]"), (row) => {
          const cards = Array.from(row.querySelectorAll<HTMLElement>("[data-permanent-card]"), (card): CardGeometry => {
            const { x, y, width, height } = rect.call(card);
            return { id: card.dataset.groupedIds ?? card.dataset.permanentCard!, layoutWidth: card.offsetWidth, box: [x, y, width, height] };
          }).sort((first, second) => first.id.localeCompare(second.id));
          const { paddingLeft, paddingRight } = row.style;
          return {
            row: { paddingLeft, paddingRight, cards },
            box: roundedBox(rect.call(row)),
            scroll: [row.scrollTop, row.scrollHeight],
          };
        });
        rows = geometry.map(({ row }) => row);
        const lines = currentLane && trigger.kind === "rail" ? linesIn(currentLane) : "";
        frames.push({
          sinceMove, padded, railClear, lines, footprintWidths,
          flightVisible, drawLanded,
        });
        footprintWidths = [];
        footprint = undefined;
        const picture = JSON.stringify([geometry.map(({ row, box, scroll }) => [
          row.paddingLeft, row.paddingRight, row.cards.map((card) => [card.id, card.layoutWidth, card.box.map(Math.round)]), box, scroll,
        ]), roundedBox(railBox), padded, lines]);
        if (picture !== previous || !currentLane?.offsetWidth || !released) {
          quietSince = time;
          quietFrames = 0;
        } else {
          quietFrames++;
        }
        previous = picture;
        if (quietFrames >= 8 && time - quietSince >= quietMs) finish(true);
        else queueFrame();
      };
      const queueFrame = () => {
        request = requestAnimationFrame(() => channel.port2.postMessage(null));
      };
      channel.port1.onmessage = sample;
      sample();
      if (trigger.kind === "rail") moveRail();
      if (trigger.kind === "still" || trigger.kind === "rail") startBudget();
    });
    Object.assign(window, { boardWatch: { done, startBudget } satisfies PageWatch });
  }, { viewer, row, railSelector, trigger, clearedRailStyle });
}

async function watchAction(page: Page, trigger: Trigger, action: () => Promise<void>, row = creatureRow) {
  await startBoardWatch(page, trigger, row);
  await action();
  await page.evaluate(() => (window as unknown as { boardWatch: PageWatch }).boardWatch.startBudget());
}

async function finishBoardWatch(page: Page) {
  const seen = await page.evaluate(() => (window as unknown as { boardWatch: PageWatch }).boardWatch.done);
  expect(seen.settled, "the board reached its expected end state and stayed still").toBe(true);
  return seen;
}

async function stableBoard(page: Page, row = creatureRow) {
  await startBoardWatch(page, { kind: "still" }, row);
  const { frames, rows } = await finishBoardWatch(page);
  return { padded: frames.at(-1)!.padded, rows };
}

async function waitForRoom(page: Page, row = creatureRow, overlapCard?: string) {
  if (overlapCard && await page.locator(row).getAttribute("data-rail-padded") === null) {
    await expect(page.locator(overlapCard).first()).toBeVisible({ timeout: 5000 });
    await expect(page.locator(`${railSelector} .corner-action-panel`)).toBeVisible({ timeout: 5000 });
    await placeRailOver(page, overlapCard);
  }
  await expect(page.locator(row)).toHaveAttribute("data-rail-padded", "", { timeout: 5000 });
  const before = await stableBoard(page, row);
  expect(before.padded, "the starting row still reserves rail room after settling").toBe(true);
  return before;
}

async function expectRoomReleased(page: Page, kind: "restore" | "draw") {
  const { frames, aimedAtDrawnCard, changedAt, releasedAt } = await finishBoardWatch(page);
  const moved = frames.filter((frame) => frame.sinceMove !== null);
  expect(moved.length, "the card change triggered the rail move").toBeGreaterThan(0);
  if (kind === "draw") {
    expect(moved[0]?.padded, "the row still reserved rail room when the rail moved during the draw").toBe(true);
    expect(aimedAtDrawnCard, "the visible projection aimed at the drawn card's hand slot").toBe(true);
    const takeoff = moved.findIndex(({ flightVisible }) => flightVisible);
    const landing = moved.findIndex(({ flightVisible, drawLanded }) => !flightVisible && drawLanded);
    expect(takeoff, "the drawn card was painted in flight after the rail moved").toBeGreaterThanOrEqual(0);
    expect(landing, "the flight ended and the drawn card was visible in hand").toBeGreaterThan(takeoff);
    const earlyReleases = moved.filter(({ flightVisible, padded }, index) => !padded && (index < landing || flightVisible));
    expect(earlyReleases.map(({ sinceMove }) => Math.round(sinceMove!)),
      "the row released room before the draw handoff was complete, at these times in ms").toEqual([]);
  } else {
    expect(changedAt, "the observer saw the restored card change").not.toBeNull();
    expect(releasedAt, "the observer saw the row release its room").not.toBeNull();
    if (changedAt !== null && releasedAt !== null) {
      expect(releasedAt - changedAt, "the row kept its room through the restore hold").toBeGreaterThanOrEqual(restoreHoldMs);
    }
  }
  const released = moved.findIndex(({ padded }) => !padded);
  expect(released, "the row released its room").toBeGreaterThanOrEqual(0);
  expect(moved[released]?.railClear, "the rail was clear when the row released its room").toBe(true);
  expect(moved.slice(released).some(({ padded, railClear }) => padded || !railClear),
    "the row stayed unpadded with the rail clear through settling").toBe(false);
}

test("the creature row does not flip back between line layouts when the rail moves", async ({ page }) => {
  await loadBoard(page, boardState(BOARD(24)), landscape);
  await waitForRoom(page);
  await startBoardWatch(page, { kind: "rail" });
  const { frames, rows } = await finishBoardWatch(page);
  const release = frames.findIndex(({ padded }) => !padded);
  expect(release, "the creature row released its room").toBeGreaterThan(0);
  expect(frames[release]?.railClear, "the rail was clear when the row released its room").toBe(true);
  expect(frames.slice(release).every(({ padded, railClear }) => !padded && railClear),
    "the row stayed unpadded with the rail clear through settling").toBe(true);
  const layouts = frames.map(({ lines }) => lines).filter((lines, index, all) => index === 0 || lines !== all[index - 1]);
  expect(layouts[0]).toContain("|");
  expect(layouts.at(-1), "the wider row chose different line breaks").not.toBe(layouts[0]);
  expect(new Set(layouts).size, `the row revisited a line layout: ${layouts.join(" -> ")}`).toBe(layouts.length);
  const settledWidth = rows.flatMap(({ cards }) => cards).find(({ id }) => id === "1050")?.layoutWidth;
  expect(settledWidth, "the settled creature has a measurable width").toBeGreaterThan(0);
  expect(frames[release].footprintWidths.length, "the release frame includes a footprint measurement").toBeGreaterThan(0);
  const measuredWidths = frames.slice(0, release + 1).flatMap(({ footprintWidths }) => footprintWidths);
  expect([...new Set(measuredWidths)], "every unpadded footprint measurement through release used the settled fit")
    .toEqual([settledWidth]);

  await page.locator(railSelector).evaluate((rail, name) => {
    rail.classList.remove(name);
    document.getElementById(name)?.remove();
  }, clearedRailStyle);
  await placeRailOver(page, `${creatureRow} [data-permanent-card]`, "left");
  await stableBoard(page);
  const parked = await page.locator(railSelector).evaluate((rail: HTMLElement, { viewer, creatureRow }) => {
    const area = document.querySelector(viewer)!.getBoundingClientRect();
    const box = rail.getBoundingClientRect();
    const row = document.querySelector<HTMLElement>(creatureRow)!;
    const cards = Array.from(row.querySelectorAll("[data-permanent-card]"), (card) => card.getBoundingClientRect());
    const controls = Array.from(rail.querySelectorAll(
      "[data-testid='turn-status-line'], button:not(.corner-action-fading button), .corner-action-panel, [data-combat-phase-indicator]",
    )).filter((control) => !control.closest("[data-rail-nudge]")).map((control) => control.getBoundingClientRect());
    const overlaps = controls.filter((control) => control.width > 0 && control.height > 0 && cards.some((card) =>
      card.width > 0 && card.height > 0 && card.left < control.right - 1 && card.right > control.left + 1
      && card.top < control.bottom - 1 && card.bottom > control.top + 1));
    return {
      onLeft: box.left >= area.left - 1 && box.right <= area.left + area.width / 2 + 1
        && box.top < area.bottom && box.bottom > area.top,
      padding: Number.parseFloat(row.style.paddingLeft),
      overlaps: overlaps.length,
    };
  }, { viewer, creatureRow });
  expect(parked.onLeft, "the rail remains on the left half of the board").toBe(true);
  expect(parked.overlaps, "the cards clear the parked rail's controls").toBe(0);
  expect(parked.padding, "the row made room on the side of the dragged rail").toBeGreaterThan(0);
});

test("restoring one more creature keeps the row beside the rail until the board settles", async ({ page }) => {
  // Both boards still exceed the fitted-row threshold of twelve distinct groups.
  await loadBoard(page, boardState(BOARD(16)), landscape);
  await waitForRoom(page, creatureRow, `${creatureRow} [data-permanent-card]`);
  await prepareRestore(page, boardState(BOARD(17)));
  await expect(page.locator(creature(1066))).toHaveCount(0);
  await watchAction(page, { kind: "added", selector: creature(1066) }, () => restore(page));
  await expect(page.locator(creature(1066))).toBeVisible({ timeout: 5000 });
  await expectRoomReleased(page, "restore");
});

test("restoring one fewer creature keeps the row beside the rail until the board settles", async ({ page }) => {
  await loadBoard(page, boardState(BOARD(17)), landscape);
  await waitForRoom(page, creatureRow, `${creatureRow} [data-permanent-card]`);
  await prepareRestore(page, boardState(BOARD(16)));
  await expect(page.locator(creature(1066))).toBeVisible({ timeout: 5000 });
  await watchAction(page, { kind: "removed", selector: creature(1066) }, () => restore(page));
  await expect(page.locator(creature(1066))).toHaveCount(0, { timeout: 5000 });
  await expectRoomReleased(page, "restore");
});

function landState(played: boolean) {
  const state = boardState([{ lands: 8, creatures: 12, tokens: 0, artifacts: 7, commander: true }, { lands: 3, creatures: 2, tokens: 0 }]);
  // Five identical lands already use one representative. Restoring another must keep that face.
  for (const id of [1000, 1001, 1002, 1003, 1004]) state.objects[id].counters = {};
  if (played) {
    const id = state.players[0].hand.shift()!;
    Object.assign(state.objects[id], { zone: "Battlefield", counters: {} });
    state.battlefield.push(id);
    state.lands_played_this_turn = 1;
    state.players[0].lands_played_this_turn = 1;
  }
  return state;
}

test("restoring a land into an existing pile keeps the row beside the rail until the board settles", async ({ page }) => {
  const lands = `${viewer} [data-debug-label="Lands"]`;
  const pile = `${lands} [data-permanent-card][data-grouped-ids~="1000"]`;
  const played = `${pile}[data-grouped-ids~="5000"]`;
  await loadBoard(page, landState(false), portrait, { collapseLands: "off" });
  const row = `${viewer} [data-rail-yield]:has([data-debug-label="Lands"])`;
  await expect(page.locator(pile)).toBeVisible({ timeout: 5000 });
  await waitForRoom(page, row, pile);
  await prepareRestore(page, landState(true));
  const face = await page.locator(pile).getAttribute("data-permanent-card");
  await expect(page.locator(played)).toHaveCount(0);
  await watchAction(page, { kind: "added", selector: played }, () => restore(page), row);
  await expect(page.locator(played)).toBeVisible({ timeout: 5000 });
  await expect(page.locator(played)).toHaveAttribute("data-permanent-card", face!, { timeout: 5000 });
  await expectRoomReleased(page, "restore");
});

test("a card filling the hand keeps the row beside the rail until the draw lands", async ({ page }) => {
  const state = boardState(BOARD(24));
  state.phase = "Upkeep";
  state.objects[5010] = boardObject(5010, 0, "creature", { zone: "Library" });
  state.players[0].library = [5010];
  await loadBoard(page, state, landscape, {
    cardAnimationStyle: "classic",
    dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
  });
  await waitForRoom(page, creatureRow, `${creatureRow} [data-permanent-card]`);
  const drawn = '[data-draw-hand="0"] [data-draw-hand-card="5010"]';
  await expect(page.locator("[data-hand-draw-flight]")).toHaveCount(0);
  await expect(page.locator(drawn)).toHaveCount(0);
  const draw = page.getByRole("button", { name: "Go to Draw", exact: true });
  await watchAction(page, { kind: "draw", selector: drawn }, () => draw.click());
  await expect(page.locator(drawn)).toBeVisible({ timeout: 5000 });
  await expectRoomReleased(page, "draw");
});

async function expectCreatures(page: Page, seats: Seat[]) {
  for (const [seat, { creatures, tokens }] of seats.entries()) {
    const lane = page.getByTestId(`player-area-${seat}`).locator(':is([data-debug-label="Creatures"], [data-creature-row])');
    const cards = lane.locator("[data-permanent-card], [data-grouped-ids]");
    const expected = [
      ...Array.from({ length: creatures }, (_, index) => String(1050 + seat * 100 + index)),
      ...Array.from({ length: tokens }, (_, index) => String(3000 + seat * 100 + index)),
    ].sort();
    await expect.poll(() => cards.evaluateAll((faces) => Array.from(new Set(faces.flatMap((face) =>
      (face.getAttribute("data-grouped-ids") ?? face.getAttribute("data-permanent-card") ?? "").split(/\s+/).filter(Boolean),
    ))).sort()), { timeout: 5000, message: `seat ${seat} shows exactly the expected creatures` }).toEqual(expected);
  }
}

test("restoring a smaller board gives it the same card sizes and rail room as a fresh load", async ({ page }) => {
  test.setTimeout(55_000);
  const remaining = boardState(BOARD(2));
  const preferences = {
    dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
  };
  await loadBoard(page, boardState(BOARD(24)), landscape, preferences);
  await expect(page.locator(`${railSelector} .corner-action-panel`)).toBeVisible({ timeout: 5000 });
  const flexLayout = await placeRailOver(page, `${creatureRow} [data-permanent-card]`);
  await prepareRestore(page, remaining);
  const crowded = (await waitForRoom(page)).rows;
  await expectCreatures(page, BOARD(24));
  await restore(page);
  await expectCreatures(page, BOARD(2));
  const settled = (await stableBoard(page)).rows;
  await expectCreatures(page, BOARD(2));

  const room = (rows: RowGeometry[]) => rows.map(({ paddingLeft, paddingRight }) => [paddingLeft, paddingRight]);
  const survivingBear = (rows: RowGeometry[]) => {
    const bear = rows.flatMap(({ cards }) => cards).find(({ id }) => id === "1050");
    if (!bear) throw new Error("The surviving creature must have a card box");
    const [, , width, height] = bear.box;
    expect(Math.min(width, height), "the surviving creature has a measurable painted size").toBeGreaterThan(0);
    return { width, height };
  };
  const before = survivingBear(crowded);
  const after = survivingBear(settled);
  const tolerancePx = 1;
  expect(Math.max(Math.abs(before.width - after.width), Math.abs(before.height - after.height)),
    "the surviving creature changed size on screen as the board shrank").toBeGreaterThan(tolerancePx);

  const fresh = await page.context().newPage();
  try {
    await loadBoard(fresh, remaining, landscape, { ...preferences, flexLayout });
    await expectCreatures(fresh, BOARD(2));
    const expected = (await stableBoard(fresh)).rows;
    await expectCreatures(fresh, BOARD(2));
    expect.soft(room(settled), "rail room after creatures leave matches a fresh load").toEqual(room(expected));
    const idsByRow = (rows: RowGeometry[]) => rows.map(({ cards }) => cards.map(({ id }) => id));
    expect(idsByRow(settled), "the settled rows show the same card faces as a fresh load").toEqual(idsByRow(expected));
    const differences = settled.flatMap(({ cards }, row) => cards.flatMap(({ id, box }, index) => {
      const freshBox = expected[row].cards[index].box;
      return box.some((value, edge) => Math.abs(value - freshBox[edge]) > tolerancePx)
        ? [{ row, id, box, freshBox }] : [];
    }));
    expect(differences, "the painted card positions and sizes match a fresh load within one pixel").toEqual([]);
  } finally {
    await fresh.close();
  }
});
