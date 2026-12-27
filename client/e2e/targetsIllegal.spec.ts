/// <reference lib="dom" />
import { readdirSync, readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";

// Entry 27: a resolving spell or ability whose every target is illegal holds
// its stack card grey for 450 ms times the animation pace while the game moves
// on. These specs drive the real WASM engine through the shipped Load Game
// State UI, with the engine's own card fixtures for every card on screen.
//
// Card text (MTGJSON fixtures):
//   Lightning Bolt — "Lightning Bolt deals 3 damage to any target."
//   Unsummon — "Return target creature to its owner's hand."
//   Grizzly Bears — 2/2 creature.
//   Flametongue Kavu — "When this creature enters, it deals 4 damage to target creature."
//   Prodigal Sorcerer — "{T}: This creature deals 1 damage to any target."

type Json = Record<string, unknown>;
type Scene = "bolt-fizzle" | "prodigal-over-bolt" | "kavu-trigger" | "prodigal-ability";

interface Box {
  left: number;
  top: number;
  right: number;
  bottom: number;
  width: number;
  height: number;
}

interface TraceSample {
  t: number;
  greyIds: number[];
  /** Whether any grey card can still be reached (not inert, takes pointer
   *  events, or carries the Next badge). */
  greyReachable: boolean;
  grayscaleIds: number[];
  labelVisible: boolean;
  noticeVisible: boolean;
  mainLabel: string;
  panelCount: number | null;
  graveyardIds: string;
  graveyardBoltVisible: boolean;
  flightVisible: boolean;
  callout: { present: boolean; inert: boolean; ariaHidden: boolean } | null;
  life1: string | null;
  panelRect: Box | null;
  entries: Record<string, Box>;
  liveIds: number[];
}

interface TraceMark {
  t: number;
  kind: string;
  value?: string;
  /** The main button's label at the moment of the input. */
  mainLabel?: string;
  /** The opponent's life at the moment of the input. */
  life1?: string;
}

interface Trace {
  samples: TraceSample[];
  marks: TraceMark[];
}

const FIXTURES = new URL("../../crates/engine/tests/fixtures/integration_cards/", import.meta.url);
const contract = (name: string): Json =>
  JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8")) as Json;
const stateUpdate = contract("state_update.json");
const native = (stateUpdate.data as Json).state as Json;
const playerTemplate = (native.players as Json[])[0];
const objectDefaults = contract("game_object.json");

const database: Record<string, Json> = {};
function fixtureCard(key: string): Json {
  const cached = database[key];
  if (cached) return cached;
  for (const file of readdirSync(FIXTURES)) {
    if (!file.endsWith(".jsonl")) continue;
    const line = readFileSync(new URL(file, FIXTURES), "utf8").split("\n")
      .find((entry) => entry.startsWith(`{"key":${JSON.stringify(key)},`));
    if (line) {
      const parsed = JSON.parse(line) as { card: Json };
      return (database[key] = parsed.card);
    }
  }
  throw new Error(`no fixture card ${key}`);
}

const CARD_KEYS = [
  "lightning bolt",
  "unsummon",
  "grizzly bears",
  "flametongue kavu",
  "prodigal sorcerer",
  "mountain",
  "island",
  "forest",
] as const;
for (const key of CARD_KEYS) fixtureCard(key);

const fixed = (value: unknown) => {
  if (value == null) return null;
  if (typeof value === "object") {
    const typed = value as { value: number };
    return typed.value;
  }
  return Number(value);
};

/** One game object from its fixture, in the adapter contract's shape. */
function object(key: string, id: number, owner: number, zone: string): Json {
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
    counters: {}, timestamp: 1, entered_battlefield_turn: 0,
  };
}

/** Seat 0's main phase: the hand and lands on seat 0's side, Bears on seat 1's. */
function boardState(
  hand: [string, number][],
  yours: [string, number][],
  opponent: [string, number][],
): Json {
  const objects = [
    ...hand.map(([key, id]) => object(key, id, 0, "Hand")),
    ...yours.map(([key, id]) => object(key, id, 0, "Battlefield")),
    ...opponent.map(([key, id]) => object(key, id, 1, "Battlefield")),
    ...[0, 1].flatMap((seat) =>
      Array.from({ length: 6 }, (_, index) => object("forest", 300 + seat * 10 + index, seat, "Library"))),
  ];
  const zone = (name: string, seat: number) =>
    objects.filter((entry) => entry.zone === name && entry.owner === seat).map((entry) => entry.id as number);
  return {
    ...native, rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    ability_onset_record: "Recorded",
    format_config: { ...(native.format_config as Json), min_players: 2, max_players: 2 },
    players: [0, 1].map((id) => ({
      ...playerTemplate, id,
      hand: zone("Hand", id), library: zone("Library", id), graveyard: zone("Graveyard", id),
    })),
    seat_order: [0, 1],
    objects: Object.fromEntries(objects.map((entry) => [entry.id as number, entry])),
    battlefield: objects.filter((entry) => entry.zone === "Battlefield").map((entry) => entry.id as number),
    stack: [], exile: [], command_zone: [], next_object_id: 900,
    priority_player: 0, priority_passes: [], priority_passing_modes: { 0: "FullControl" },
    waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

const SCENE_BOARDS: Record<Scene, () => Json> = {
  "bolt-fizzle": () => boardState(
    [["lightning bolt", 10], ["unsummon", 11]],
    [["mountain", 100], ["island", 101]],
    [["grizzly bears", 150]],
  ),
  "prodigal-over-bolt": () => boardState(
    [["lightning bolt", 10], ["unsummon", 11]],
    [["mountain", 100], ["island", 101], ["prodigal sorcerer", 102]],
    [["grizzly bears", 150]],
  ),
  "kavu-trigger": () => boardState(
    [["flametongue kavu", 10], ["unsummon", 11]],
    [
      ["mountain", 100], ["mountain", 101], ["mountain", 102],
      ["mountain", 103], ["island", 104],
    ],
    [["grizzly bears", 150]],
  ),
  "prodigal-ability": () => boardState(
    [["unsummon", 10]],
    [["island", 100], ["prodigal sorcerer", 101]],
    [["grizzly bears", 150]],
  ),
};

interface LoadOptions {
  speed: number;
  effectsPacing?: number;
  reducedMotion?: boolean;
}

async function load(page: Page, board: Json, options: LoadOptions): Promise<void> {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) =>
    route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  if (options.reducedMotion) await page.emulateMedia({ reducedMotion: "reduce" });
  const preferences = {
    version: 43,
    state: {
      language: "en",
      nativeEngineEnabled: false,
      boardBackground: "none",
      vfxQuality: "minimal",
      cardAnimationStyle: "classic",
      animationSpeedMultiplier: options.speed,
      pacingMultipliers: { effects: options.effectsPacing ?? 1, combat: 1, banners: 1 },
      priorityPassingMode: "FullControl",
      masterVolume: 0, sfxVolume: 0, musicVolume: 0,
      logPanelLastChoice: "closed",
      multiplayerSplitLayoutNudgeDismissed: true,
      dismissedFlowHelpNudge: true,
      dismissedSandboxToolsNudge: true,
      dismissedReportCardNudge: true,
    },
  };
  await page.addInitScript((prefs) => {
    localStorage.setItem("phase-preferences", JSON.stringify(prefs));
  }, preferences);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click({ timeout: 5_000 });
  await page.getByRole("textbox").fill(JSON.stringify(board));
  await page.getByRole("button", { name: "Load", exact: true }).click({ timeout: 5_000 });
  await expect(page.getByTestId("player-area-0")).toBeVisible({ timeout: 30_000 });
  const dismiss = page.getByRole("button", { name: "Dismiss", exact: true });
  if ((await dismiss.count()) > 0 && await dismiss.first().isVisible()) {
    await dismiss.first().click({ timeout: 5_000 }).catch(() => undefined);
  }
}

/** Live stack object ids in stack order, expanding grouped rows' data-grouped-ids. */
async function liveStackObjectIds(page: Page): Promise<number[]> {
  return page.evaluate(() => {
    const ids: number[] = [];
    for (const entry of Array.from(
      document.querySelectorAll<HTMLElement>("[data-stack-entry]:not([data-stack-departing])"),
    )) {
      const grouped = entry.getAttribute("data-grouped-ids");
      if (grouped && grouped.trim() !== "") {
        for (const part of grouped.trim().split(/\s+/)) {
          const id = Number(part);
          if (Number.isFinite(id)) ids.push(id);
        }
      } else {
        const id = Number(entry.getAttribute("data-stack-entry"));
        if (Number.isFinite(id)) ids.push(id);
      }
    }
    return ids;
  });
}

async function liveStackCount(page: Page): Promise<number> {
  return (await liveStackObjectIds(page)).length;
}

async function activate(locator: Locator, touch: boolean): Promise<void> {
  if (touch) await locator.tap({ timeout: 5_000 });
  else await locator.click({ timeout: 5_000 });
}

async function openMobileHand(page: Page, touch: boolean): Promise<void> {
  if (await page.locator("[data-draw-drawer-hand]").isVisible().catch(() => false)) return;
  const point = await page.evaluate(() => {
    const hand = document.querySelector<HTMLElement>("[data-player-hand]");
    if (!hand) return null;
    const r = hand.getBoundingClientRect();
    for (let y = r.top + 2; y < r.bottom; y += 4) {
      for (let x = r.left + 2; x < r.right; x += 4) {
        const hit = document.elementFromPoint(x, y);
        if (hit && hand.contains(hit)) return { x, y };
      }
    }
    return null;
  });
  if (point) {
    if (touch) await page.touchscreen.tap(point.x, point.y);
    else await page.mouse.click(point.x, point.y);
  } else {
    const card = page.locator("[data-hand-card]").first();
    const box = await card.boundingBox();
    if (!box) throw new Error("no hand surface opens the mobile hand drawer");
    const x = box.x + box.width / 2;
    const y = box.y + box.height / 2;
    if (touch) await page.touchscreen.tap(x, y);
    else await page.mouse.click(x, y);
  }
  await expect(page.locator("[data-draw-drawer-hand]")).toBeVisible({ timeout: 15_000 });
}

/** Longer than two presses may lie apart to count as one double press (`DOUBLE_PRESS_MS`), whose second half never passes. */
const NEXT_PRESS_MS = 300;

async function pressSpace(page: Page): Promise<void> {
  await page.evaluate(() => {
    const active = document.activeElement;
    if (active && active !== document.body) (active as HTMLElement).blur();
  });
  await page.keyboard.press("Space");
}

async function waitForPassReady(...locators: Locator[]): Promise<void> {
  await expect.poll(async () => {
    for (const locator of locators) {
      const button = locator.first();
      if ((await button.count()) === 0 || !await button.isVisible() || !await button.isEnabled()) continue;
      // Space is admitted once the new words reach the midpoint of their fade.
      const wordsShowing = await button.evaluate((element) =>
        [element, ...Array.from(element.querySelectorAll("[data-corner-label]"))].every((part) =>
          part.getAnimations().every((animation) => {
            const effect = animation.effect;
            const progress = effect?.getComputedTiming().progress;
            return animation.playState !== "running" || progress == null || progress >= 0.5
              || !(effect instanceof KeyframeEffect) || !effect.getKeyframes().some((frame) => "opacity" in frame);
          })));
      if (wordsShowing) return true;
    }
    return false;
  }, { timeout: 30_000 }).toBe(true);
}

/** The one priority-pass control: "Pass Priority" on another's turn, "Resolve" on your own with a stack. */
async function passPriority(page: Page): Promise<void> {
  await waitForPassReady(
    page.getByRole("button", { name: "Pass Priority", exact: true }),
    page.getByRole("button", { name: "Resolve", exact: true }),
  );
  await pressSpace(page);
}

async function waitForCastOffer(page: Page, touch: boolean, before: number): Promise<void> {
  await expect.poll(async () => {
    const pay = page.getByRole("button", { name: /^(?:Auto|Pay)$/ }).first();
    if ((await pay.count()) > 0 && await pay.isVisible()) return "pay";
    if ((await page.locator("[data-targeting-prompt]").count()) > 0) return "prompt";
    if ((await liveStackCount(page)) > before) return "stack";
    return null;
  }, { timeout: 30_000 }).not.toBeNull();
  const pay = page.getByRole("button", { name: /^(?:Auto|Pay)$/ }).first();
  if ((await pay.count()) > 0 && await pay.isVisible()) await activate(pay, touch);
}

/** Cast a hand card directly: double-click on desktop, tap it in the full-hand drawer on phones. */
async function cast(page: Page, handId: number, touch: boolean): Promise<void> {
  const width = page.viewportSize()?.width ?? 1280;
  const before = await liveStackCount(page);
  if (width < 1024) {
    await openMobileHand(page, touch);
    const card = page.locator(`[data-drawer-card][data-object-id="${handId}"]`);
    await expect(card).toBeVisible({ timeout: 15_000 });
    await card.scrollIntoViewIfNeeded();
    await activate(card, touch);
  } else {
    // A desktop click selects a hand card; a double click plays it (PlayerHand.tsx handleCardDoubleClick).
    const card = page.locator(`[data-hand-card][data-object-id="${handId}"]`);
    await expect(card).toBeVisible({ timeout: 15_000 });
    await card.dispatchEvent("dblclick", undefined, { timeout: 5_000 });
  }
  await waitForCastOffer(page, touch, before);
}

async function choosePermanent(page: Page, id: number, touch: boolean): Promise<void> {
  const target = page.locator(`[data-permanent-card="${id}"]`).first();
  await expect(target).toBeVisible({ timeout: 20_000 });
  await activate(target, touch);
}

async function promptClosesWithin(prompt: Locator, timeout: number): Promise<boolean> {
  return expect(prompt).toHaveCount(0, { timeout }).then(() => true, () => false);
}

async function pickPermanent(page: Page, id: number, touch: boolean): Promise<void> {
  const prompt = page.locator("[data-targeting-prompt]");
  await expect(prompt).toBeVisible({ timeout: 20_000 });
  for (let attempt = 1; attempt <= 4; attempt++) {
    await choosePermanent(page, id, touch);
    if (await promptClosesWithin(prompt, 700)) return;
  }
  await expect(prompt).toHaveCount(0, { timeout: 20_000 });
}

async function castAt(
  page: Page,
  handId: number,
  targetId: number | undefined,
  expected: number,
  touch = false,
): Promise<void> {
  await cast(page, handId, touch);
  const prompt = page.locator("[data-targeting-prompt]");
  await expect.poll(async () => (await prompt.count()) > 0 || (await liveStackCount(page)) >= expected, {
    timeout: 30_000,
  }).toBe(true);
  if ((await prompt.count()) === 0) {
    await expect.poll(async () => liveStackCount(page), { timeout: 30_000 }).toBeGreaterThanOrEqual(expected);
    return;
  }
  if (targetId === undefined) throw new Error(`cast ${handId}: the target prompt asks for a target`);
  await pickPermanent(page, targetId, touch);
  await expect.poll(async () => liveStackCount(page), { timeout: 30_000 }).toBeGreaterThanOrEqual(expected);
}

async function castAtOpponent(page: Page, handId: number, expected: number, touch = false): Promise<void> {
  await cast(page, handId, touch);
  const prompt = page.locator("[data-targeting-prompt]");
  await expect.poll(async () => (await prompt.count()) > 0 || (await liveStackCount(page)) >= expected, {
    timeout: 30_000,
  }).toBe(true);
  if ((await prompt.count()) === 0) {
    await expect.poll(async () => liveStackCount(page), { timeout: 30_000 }).toBeGreaterThanOrEqual(expected);
    return;
  }
  const choices = page.locator("[data-board-choice-actions] button").filter({ hasText: /^Choose: / });
  const opponentChoice = async (): Promise<Locator | null> => {
    const total = await choices.count();
    for (let index = 0; index < total; index++) {
      const choice = choices.nth(index);
      const text = (await choice.textContent())?.trim() ?? "";
      if (text !== "Choose: You") return choice;
    }
    return null;
  };
  await expect.poll(async () => (await opponentChoice()) !== null, { timeout: 20_000 }).toBe(true);
  let picked = false;
  for (let attempt = 1; attempt <= 4; attempt++) {
    const choice = await opponentChoice();
    if (choice === null) break;
    await activate(choice, touch);
    picked = true;
    if (await promptClosesWithin(prompt, 700)) break;
  }
  if (!picked) throw new Error(`cast ${handId}: no opponent player target button`);
  await expect(prompt).toHaveCount(0, { timeout: 20_000 });
  await expect.poll(async () => liveStackCount(page), { timeout: 30_000 }).toBeGreaterThanOrEqual(expected);
}

async function activateProdigal(page: Page, sorcererId: number, targetId: number, touch: boolean): Promise<void> {
  await activate(page.locator(`[data-permanent-card="${sorcererId}"]`).first(), touch);
  const prompt = page.locator("[data-targeting-prompt]");
  const activateButton = page.getByRole("button", { name: /^Activate\b/ }).first();
  await expect.poll(async () => (await prompt.count()) > 0
    || ((await activateButton.count()) > 0 && await activateButton.isVisible()), { timeout: 10_000 }).toBe(true);
  if ((await prompt.count()) === 0) await activate(activateButton, touch);
  await pickPermanent(page, targetId, touch);
}

async function passTo(page: Page, expected: number): Promise<void> {
  const before = await liveStackCount(page);
  expect(before, "the stack has something to pass for").toBeGreaterThan(expected);
  await passPriority(page);
  await expect.poll(async () => liveStackCount(page), { timeout: 30_000 }).toBe(expected);
}

async function waitForGreyLabel(page: Page, entryId?: number): Promise<void> {
  const scope = entryId !== undefined
    ? page.locator(`[data-stack-entry="${entryId}"]`)
    : page.locator("[data-stack-entry]");
  await expect(scope.filter({ hasText: "All targets illegal" }).first()).toBeVisible({ timeout: 10_000 });
}

async function waitForGreyGone(page: Page): Promise<void> {
  await expect(page.locator("[data-stack-entry]").filter({ hasText: "All targets illegal" }))
    .toHaveCount(0, { timeout: 10_000 });
}

async function startTrace(page: Page): Promise<void> {
  await page.evaluate(() => {
    const label = "All targets illegal";
    const rectOf = (element: Element): Box => {
      const r = element.getBoundingClientRect();
      return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
    };
    const isVisible = (element: Element): boolean => {
      const r = element.getBoundingClientRect();
      const style = getComputedStyle(element);
      return r.width > 0 && r.height > 0 && style.visibility !== "hidden"
        && style.display !== "none" && Number(style.opacity) > 0;
    };
    const cardWrapper = (entry: HTMLElement): HTMLElement | null =>
      Array.from(entry.children).find((child): child is HTMLElement =>
        child instanceof HTMLElement && child.style.width !== ""
        && getComputedStyle(child).overflow === "hidden") ?? null;
    const samples: TraceSample[] = [];
    const marks: TraceMark[] = [];
    let running = true;
    const tick = () => {
      if (!running) return;
      const t = performance.now();
      const entries = Array.from(document.querySelectorAll<HTMLElement>("[data-stack-entry]"));
      const greyIds: number[] = [];
      const grayscaleIds: number[] = [];
      const entryRects: Record<string, Box> = {};
      const liveIds: number[] = [];
      let greyReachable = false;
      for (const entry of entries) {
        const id = entry.getAttribute("data-stack-entry");
        if (id !== null) entryRects[id] = rectOf(entry);
        if (entry.textContent?.includes(label)) {
          greyIds.push(Number(id));
          const inert = entry.hasAttribute("inert") || entry.closest("[inert]") !== null;
          if (!inert
            || getComputedStyle(entry).pointerEvents !== "none"
            || entry.querySelector('[data-testid="stack-next-badge"]') !== null) {
            greyReachable = true;
          }
        }
        if (!entry.hasAttribute("data-stack-departing")) {
          const grouped = entry.getAttribute("data-grouped-ids");
          if (grouped && grouped.trim() !== "") {
            for (const part of grouped.trim().split(/\s+/)) {
              const liveId = Number(part);
              if (Number.isFinite(liveId)) liveIds.push(liveId);
            }
          } else if (id !== null) {
            const liveId = Number(id);
            if (Number.isFinite(liveId)) liveIds.push(liveId);
          }
        }
        const wrapper = cardWrapper(entry);
        if (wrapper && getComputedStyle(wrapper).filter.includes("grayscale(1)")) {
          grayscaleIds.push(Number(id));
        }
      }
      const labelVisible = Array.from(document.querySelectorAll<HTMLElement>("span"))
        .some((element) => element.textContent?.trim() === label && isVisible(element));
      const notice = document.querySelector<HTMLElement>("[data-targets-illegal-notice]");
      const noticeVisible = notice !== null && isVisible(notice);
      const main = document.querySelector<HTMLElement>('[data-action-button-panel] [data-corner-slot="main"]');
      const mainText = main?.querySelector<HTMLElement>("[data-corner-label]")?.textContent?.trim()
        ?? main?.textContent?.trim() ?? "";
      const panel = document.querySelector<HTMLElement>('[data-testid="stack-panel"]');
      let count: number | null = null;
      if (panel) {
        const title = Array.from(panel.querySelectorAll<HTMLElement>("span"))
          .find((span) => span.textContent?.trim() === "Stack");
        const badge = title?.parentElement?.querySelectorAll<HTMLElement>("span")[1];
        const value = badge?.textContent?.trim();
        if (value && /^\d+$/.test(value)) count = Number(value);
      }
      const pile = document.querySelector<HTMLElement>('[data-graveyard-pile="0"]');
      const graveyardIds = pile?.getAttribute("data-grouped-ids") ?? "";
      const graveyardBoltVisible = pile !== null && (
        (pile.textContent?.includes("Lightning Bolt") ?? false)
        || Array.from(pile.querySelectorAll<HTMLImageElement>("img"))
          .some((img) => img.alt.includes("Lightning Bolt") && isVisible(img))
      );
      const flightVisible = Array.from(document.querySelectorAll<HTMLElement>("[data-board-card-flight]"))
        .some(isVisible);
      const callout = document.querySelector<HTMLElement>("[data-stack-callout]");
      const life1 = document.querySelector<HTMLElement>('[data-life-total="1"]')?.textContent?.trim() ?? null;
      samples.push({
        t,
        greyIds,
        greyReachable,
        grayscaleIds,
        labelVisible,
        noticeVisible,
        mainLabel: mainText,
        panelCount: count,
        graveyardIds,
        graveyardBoltVisible,
        flightVisible,
        callout: callout
          ? {
            present: true,
            inert: callout.hasAttribute("inert"),
            ariaHidden: callout.getAttribute("aria-hidden") === "true",
          }
          : null,
        life1,
        panelRect: panel ? rectOf(panel) : null,
        entries: entryRects,
        liveIds,
      });
      requestAnimationFrame(tick);
    };
    const greyOnScreen = (): boolean => Array.from(document.querySelectorAll<HTMLElement>("[data-stack-entry]"))
      .some((entry) => entry.textContent?.includes(label));
    const onClick = (event: MouseEvent) => {
      const target = event.target instanceof Element ? event.target : null;
      if (!target) return;
      const value = greyOnScreen() ? "grey" : "no-grey";
      if (target.closest("[data-undo-button]")) marks.push({ t: performance.now(), kind: "undo-click", value });
      if (target.closest('[data-action-button-panel] [data-corner-slot="main"]')) {
        marks.push({
          t: performance.now(), kind: "main-click", value,
          life1: document.querySelector<HTMLElement>('[data-life-total="1"]')?.textContent?.trim(),
        });
      }
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === " " || event.code === "Space") {
        const main = document.querySelector<HTMLElement>('[data-action-button-panel] [data-corner-slot="main"]');
        marks.push({
          t: performance.now(), kind: "space-key", value: greyOnScreen() ? "grey" : "no-grey",
          mainLabel: main?.querySelector<HTMLElement>("[data-corner-label]")?.textContent?.trim()
            ?? main?.textContent?.trim() ?? "",
        });
      }
    };
    document.addEventListener("click", onClick, true);
    window.addEventListener("keydown", onKey, true);
    requestAnimationFrame(tick);
    const scope = window as unknown as {
      __cueTrace: { samples: TraceSample[]; marks: TraceMark[]; stop: () => void };
    };
    scope.__cueTrace = {
      samples,
      marks,
      stop: () => {
        running = false;
        document.removeEventListener("click", onClick, true);
        window.removeEventListener("keydown", onKey, true);
      },
    };
  });
}

async function readTrace(page: Page): Promise<Trace> {
  return page.evaluate(async () => {
    // One more traced frame, so the last sample shows what the page shows now.
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const scope = window as unknown as {
      __cueTrace?: { samples: TraceSample[]; marks: TraceMark[]; stop: () => void };
    };
    const trace = scope.__cueTrace;
    if (!trace) throw new Error("no cue trace installed");
    trace.stop();
    return { samples: trace.samples, marks: trace.marks };
  });
}

function greySamples(trace: Trace): TraceSample[] {
  return trace.samples.filter((sample) => sample.greyIds.length > 0);
}

test("1. nothing waits: Bolt resolves and a pass pressed during the hold takes effect", async ({ page }) => {
  // Slower pacing gives the post-commit window in which the pass button reads
  // "Go to Combat" enough room for the press and its phase change while the
  // grey card is still on screen.
  const speed = 4;
  const effectsPacing = 3;
  await page.setViewportSize({ width: 1024, height: 768 });
  await load(page, SCENE_BOARDS["bolt-fizzle"](), { speed, effectsPacing });
  await castAt(page, 10, 150, 1);
  await castAt(page, 11, undefined, 2);
  await passTo(page, 1);
  await startTrace(page);
  await passPriority(page);
  await waitForGreyLabel(page);
  // Bolt's failed resolution commits while its grey card stays held: the board
  // is PreCombatMain with an empty stack and seat 0 holds priority, so the one
  // pass button offers "Go to Combat". Space the presses apart, then wait for
  // the new words to admit the second press.
  await page.waitForTimeout(NEXT_PRESS_MS);
  await waitForPassReady(page.locator("[data-action-button-panel]")
    .getByRole("button", { name: "Go to Combat", exact: true }));
  await pressSpace(page);
  // Consecutive passes end PreCombatMain, so the next pass offered is
  // BeginCombat -> DeclareAttackers: a phase change only this pass can cause.
  const waitForMainLabel = (expected: string) =>
    page.waitForFunction((wanted: string) => {
      const main = document.querySelector<HTMLElement>('[data-action-button-panel] [data-corner-slot="main"]');
      const text = main?.querySelector<HTMLElement>("[data-corner-label]")?.textContent?.trim()
        ?? main?.textContent?.trim() ?? "";
      return text === wanted;
    }, expected, { timeout: 30_000 });
  await waitForMainLabel("Go to Attackers");
  await waitForGreyGone(page);
  await expect(page.locator("[data-stack-entry]")).toHaveCount(0, { timeout: 5_000 });
  const trace = await readTrace(page);
  const greys = greySamples(trace);
  expect(greys.length, "the grey card was on screen").toBeGreaterThan(0);
  const firstGrey = greys[0];
  const lastGrey = greys[greys.length - 1];
  expect(firstGrey.greyIds).toHaveLength(1);
  const boltId = firstGrey.greyIds[0];
  expect(greys.every((sample) => sample.greyIds.length === 1)).toBe(true);
  expect(greys.every((sample) => !sample.greyReachable),
    "no grey frame is reachable from the first one on").toBe(true);
  expect(greys.every((sample) => sample.panelCount === 0),
    "the lone grey card is not counted in the stack panel").toBe(true);
  expect(greys.some((sample) => sample.grayscaleIds.includes(boltId)), "the card is grey during the hold").toBe(true);
  expect(greys.some((sample) => sample.graveyardIds.split(" ").includes(String(boltId))),
    "Bolt is in the graveyard in the game state while the grey card shows").toBe(true);
  expect(greys.every((sample) => !sample.graveyardBoltVisible),
    "no visible graveyard Bolt while the grey card shows").toBe(true);
  expect(greys.every((sample) => !sample.flightVisible),
    "no card flight while the grey card shows").toBe(true);
  const pressMarks = trace.marks.filter((mark) => mark.kind === "space-key" && mark.value === "grey");
  expect(pressMarks.length, "a pass was pressed while the grey card was on screen").toBeGreaterThan(0);
  const passMark = pressMarks[pressMarks.length - 1];
  expect(passMark.mainLabel, "the pass was offered as Go to Combat at the press").toBe("Go to Combat");
  const resultSample = trace.samples.find((sample) => sample.t >= passMark.t && sample.mainLabel === "Go to Attackers");
  expect(resultSample, "the Space pass advanced PreCombatMain to BeginCombat (Go to Attackers)").toBeDefined();
  expect(resultSample!.greyIds, "the pass took effect while the grey card was still on screen").toContain(boltId);
  // The pass changes no stack entry, so it must not cut the hold short: the
  // grey card stays for 450 ms times speed and effects pacing.
  const naturalEnd = firstGrey.t + 450 * speed * effectsPacing;
  const gone = trace.samples.find((sample) => sample.t > lastGrey.t);
  expect(gone?.t, "the hold was not cut short by the pass").toBeGreaterThan(naturalEnd - 300);
  expect(trace.samples[trace.samples.length - 1].greyIds).toHaveLength(0);
});

test.describe("2. two items (touch)", () => {
  test.use({ hasTouch: true });
  test("B is inert under the hold, A resolves during it", async ({ page }) => {
    // Slower effects pacing lengthens the hold (450 ms times speed and effects
    // pacing), leaving a clear gap between the press's early end and natural expiry.
    const speed = 2;
    const effectsPacing = 3;
    await page.setViewportSize({ width: 1024, height: 768 });
    await load(page, SCENE_BOARDS["prodigal-over-bolt"](), { speed, effectsPacing });
    await castAtOpponent(page, 10, 1, true);
    await activateProdigal(page, 102, 150, true);
    await expect.poll(async () => liveStackCount(page), { timeout: 30_000 }).toBe(2);
    await castAt(page, 11, 150, 3, true);
    await expect.poll(async () => liveStackCount(page), { timeout: 30_000 }).toBe(3);
    await passTo(page, 2);
    const ids = await liveStackObjectIds(page);
    expect(ids).toHaveLength(2);
    const [aId, bId] = ids;
    await startTrace(page);
    await page.evaluate(({ aId: a, bId: b }) => {
      const label = "All targets illegal";
      const probe: { hit: Record<string, unknown> | null } = { hit: null };
      const tick = () => {
        if (probe.hit !== null) return;
        const aEl = document.querySelector<HTMLElement>(`[data-stack-entry="${a}"]`);
        const bEl = document.querySelector<HTMLElement>(`[data-stack-entry="${b}"]`);
        const main = document.querySelector<HTMLButtonElement>('[data-action-button-panel] [data-corner-slot="main"]');
        // The failed ability commits early, so the Bolt below is live and Resolve is enabled while its grey card stays up.
        // The panel count and Next badge below belong to that live Bolt (a), not to the grey failed ability (b).
        if (aEl && bEl && bEl.textContent?.includes(label)
          && bEl.hasAttribute("inert") && bEl.getAttribute("aria-hidden") === "true"
          && main !== null && !main.disabled) {
          const panel = document.querySelector<HTMLElement>('[data-testid="stack-panel"]');
          let count: number | null = null;
          if (panel) {
            const title = Array.from(panel.querySelectorAll<HTMLElement>("span"))
              .find((span) => span.textContent?.trim() === "Stack");
            const badge = title?.parentElement?.querySelectorAll<HTMLElement>("span")[1];
            const value = badge?.textContent?.trim();
            if (value && /^\d+$/.test(value)) count = Number(value);
          }
          const ar = aEl.getBoundingClientRect();
          const br = bEl.getBoundingClientRect();
          const left = Math.max(ar.left, br.left);
          const right = Math.min(ar.right, br.right);
          const top = Math.max(ar.top, br.top);
          const bottom = Math.min(ar.bottom, br.bottom);
          let overlap = false;
          let hitInsideB: boolean | null = null;
          if (right - left > 1 && bottom - top > 1) {
            overlap = true;
            const x = (left + right) / 2;
            const y = (top + bottom) / 2;
            const hit = document.elementFromPoint(x, y);
            hitInsideB = hit === bEl || bEl.contains(hit);
          }
          bEl.focus();
          const focusInsideB = document.activeElement === bEl || bEl.contains(document.activeElement);
          const mainText = main.querySelector<HTMLElement>("[data-corner-label]")?.textContent?.trim()
            ?? main.textContent?.trim() ?? "";
          const record: Record<string, unknown> = {
            t: performance.now(),
            inert: bEl.hasAttribute("inert"),
            ariaHidden: bEl.getAttribute("aria-hidden") === "true",
            panelCount: count,
            aNextBadge: aEl.querySelector('[data-testid="stack-next-badge"]') !== null,
            bNextBadge: bEl.querySelector('[data-testid="stack-next-badge"]') !== null,
            overlap,
            hitInsideB,
            focusInsideB,
            mainLabel: mainText,
          };
          probe.hit = record;
          return;
        }
        requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
      const scope = window as unknown as { __targetsIllegalProbe: typeof probe };
      scope.__targetsIllegalProbe = probe;
    }, { aId, bId });
    await passPriority(page);
    await page.waitForFunction(() => {
      const scope = window as unknown as {
        __targetsIllegalProbe?: { hit: Record<string, unknown> | null };
      };
      if (scope.__targetsIllegalProbe?.hit == null) return false;
      // The panel drops a press made while a button's new words still fade in.
      const panel = document.querySelector<HTMLElement>("[data-action-button-panel]");
      return panel !== null && panel.querySelector(".corner-action-fading > *") === null
        && Array.from(panel.querySelectorAll("[data-corner-label]"))
          .every((label) => label.getAnimations().every((animation) => animation.playState !== "running"));
    }, undefined, { timeout: 30_000 });
    await page.waitForTimeout(NEXT_PRESS_MS);
    const main = await page.locator('[data-action-button-panel] [data-corner-slot="main"]').boundingBox();
    expect(main).not.toBeNull();
    await page.touchscreen.tap(main!.x + main!.width / 2, main!.y + main!.height / 2);
    const hit = await page.evaluate(() => {
      const scope = window as unknown as { __targetsIllegalProbe: { hit: Record<string, unknown> } };
      return scope.__targetsIllegalProbe.hit;
    });
    expect(hit.inert).toBe(true);
    expect(hit.ariaHidden).toBe(true);
    // The grey card (b) is a picture; the one live card (a, Bolt) is counted and is next.
    expect(hit.panelCount).toBe(1);
    expect(hit.aNextBadge).toBe(true);
    expect(hit.bNextBadge).toBe(false);
    expect(hit.focusInsideB).toBe(false);
    expect(hit.overlap).toBe(true);
    expect(hit.hitInsideB).toBe(false);
    expect(hit.mainLabel).toBe("Resolve");
    const life = page.locator('[data-life-total="1"]').first();
    await expect.poll(async () => (await life.textContent())?.trim(), { timeout: 30_000 }).toBe("17");
    await waitForGreyGone(page);
    // Life can change before the Bolt's row leaves, so the trace runs until it has.
    await expect.poll(async () => liveStackCount(page), { timeout: 30_000 }).toBe(0);
    const trace = await readTrace(page);
    const greys = greySamples(trace);
    expect(greys.length).toBeGreaterThan(0);
    const firstGrey = greys[0];
    expect(greys.every((sample) => !sample.greyReachable),
      "no grey frame is reachable from the first one on").toBe(true);
    const clickMarks = trace.marks.filter((mark) => mark.kind === "main-click" && mark.value === "grey");
    expect(clickMarks.length, "Resolve was pressed while the grey card was on screen").toBeGreaterThan(0);
    const click = clickMarks[clickMarks.length - 1];
    const gone = trace.samples.find((sample) => sample.t >= click.t && sample.greyIds.length === 0);
    expect(gone, "the grey card left after Resolve").toBeDefined();
    const commit = trace.samples.find((sample) => sample.t >= firstGrey.t && !sample.liveIds.includes(bId));
    expect(commit, "the failed ability left the live stack").toBeDefined();
    const boltLeft = trace.samples.find((sample) => sample.t >= click.t && !sample.liveIds.includes(aId));
    expect(boltLeft, "the next item (Bolt) left the live stack after the press").toBeDefined();
    const lifeChange = trace.samples.find((sample) => sample.t >= click.t && sample.life1 === "17");
    expect(lifeChange, "the next item resolved (opponent life 17) after the press").toBeDefined();
    expect(lifeChange!.life1).toBe("17");
    // The opponent's life shows that the tap was carried out, not only that the
    // grey card went.
    expect(click.life1, "Bolt had not resolved at the tap").toBe("20");
    // Natural end at 450 ms times the scene's speed and effects pacing, from the
    // first sampled grey frame. The margin is wider than frame jitter and any
    // press that only ran once the hold expired by itself.
    const naturalEnd = firstGrey.t + 450 * speed * effectsPacing;
    const holdMarginMs = 1200;
    const holdLimit = naturalEnd - holdMarginMs;
    const timings = {
      greyStart: firstGrey.t,
      commit: commit!.t,
      press: click.t,
      greyEnd: gone!.t,
      lifeChange: lifeChange!.t,
      boltLeft: boltLeft!.t,
      naturalEnd,
      holdLimit,
    };
    console.log("E27 test2 timings " + JSON.stringify(timings));
    expect(gone!.t, "the grey card is gone clearly before the hold's natural end").toBeLessThanOrEqual(holdLimit);
    expect(lifeChange!.t, "Bolt resolves clearly before the hold's natural end").toBeLessThanOrEqual(holdLimit);
    // Measured from the tap as well: a late first grey frame moves holdLimit.
    expect(lifeChange!.t - click.t, "Bolt resolves promptly after the tap").toBeLessThanOrEqual(800);
    expect(trace.samples.some((sample) => sample.life1 === "17")).toBe(true);
  });
});

test("4. ability: Flametongue Kavu's callout stays open and inert through the hold", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await load(page, SCENE_BOARDS["kavu-trigger"](), { speed: 2 });
  await castAt(page, 10, undefined, 1);
  await passPriority(page);
  await expect(page.locator('[data-permanent-card="10"]').first()).toBeVisible({ timeout: 20_000 });
  await pickPermanent(page, 150, false);
  await castAt(page, 11, 150, 2);
  await passTo(page, 1);
  const callout = page.locator("[data-stack-callout]");
  await expect(callout).toBeVisible({ timeout: 10_000 });
  await expect(callout).toContainText("Flametongue Kavu");
  await page.evaluate(() => {
    const element = document.querySelector<HTMLElement>("[data-stack-callout]");
    if (!element) throw new Error("no callout");
    const scope = window as unknown as { __calloutNode?: HTMLElement };
    scope.__calloutNode = element;
  });
  await page.evaluate(() => {
    const label = "All targets illegal";
    const probe: { hit: Record<string, unknown> | null } = { hit: null };
    const cardWrapper = (entry: HTMLElement) => Array.from(entry.children)
      .find((child): child is HTMLElement => child instanceof HTMLElement && child.style.width !== ""
        && getComputedStyle(child).overflow === "hidden") ?? null;
    const tick = () => {
      if (probe.hit !== null) return;
      const element = document.querySelector<HTMLElement>("[data-stack-callout]");
      const nodeScope = window as unknown as { __calloutNode?: HTMLElement };
      const saved = nodeScope.__calloutNode;
      const entry = Array.from(document.querySelectorAll<HTMLElement>("[data-stack-entry]"))
        .find((candidate) => candidate.textContent?.includes(label));
      if (element && entry && element.hasAttribute("inert")
        && element.getAttribute("aria-hidden") === "true") {
        const wrapper = cardWrapper(entry);
        const filter = wrapper ? getComputedStyle(wrapper).filter : "";
        if (!filter.includes("grayscale(1)")) {
          requestAnimationFrame(tick);
          return;
        }
        const r = element.getBoundingClientRect();
        probe.hit = {
          t: performance.now(),
          sameNode: element === saved,
          visible: r.width > 0 && r.height > 0 && getComputedStyle(element).visibility !== "hidden",
          inert: element.hasAttribute("inert"),
          ariaHidden: element.getAttribute("aria-hidden") === "true",
          pointerEvents: getComputedStyle(element).pointerEvents,
          text: element.textContent ?? "",
          filter,
          labelText: entry.textContent ?? "",
        };
        return;
      }
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
    const scope = window as unknown as { __targetsIllegalProbe: typeof probe };
    scope.__targetsIllegalProbe = probe;
  });
  await passPriority(page);
  await waitForGreyLabel(page);
  await expect.poll(async () => page.evaluate(() => {
    const scope = window as unknown as {
      __targetsIllegalProbe?: { hit: Record<string, unknown> | null };
    };
    return scope.__targetsIllegalProbe?.hit ?? null;
  }), { timeout: 10_000 }).not.toBeNull();
  const hit = await page.evaluate(() => {
    const scope = window as unknown as { __targetsIllegalProbe: { hit: Record<string, unknown> } };
    return scope.__targetsIllegalProbe.hit;
  });
  expect(hit.sameNode).toBe(true);
  expect(hit.visible).toBe(true);
  expect(hit.inert).toBe(true);
  expect(hit.ariaHidden).toBe(true);
  expect(hit.pointerEvents).toBe("none");
  expect(String(hit.text)).toContain("Flametongue Kavu");
  expect(String(hit.text)).toMatch(/deals 4 damage/i);
  expect(String(hit.filter)).toContain("grayscale(1)");
  expect(String(hit.labelText)).toContain("All targets illegal");
  await waitForGreyGone(page);
  await expect(page.locator("[data-stack-entry]")).toHaveCount(0, { timeout: 5_000 });
});

test("6. reduced motion: no grey card, label shows, status speaks once, and the label sits under open Settings", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await load(page, SCENE_BOARDS["bolt-fizzle"](), { speed: 1, reducedMotion: true });
  await castAt(page, 10, 150, 1);
  await castAt(page, 11, undefined, 2);
  await passTo(page, 1);
  await page.evaluate(() => {
    const scope = window as unknown as { __e27ReducedProbe?: Promise<Record<string, unknown>> };
    scope.__e27ReducedProbe = new Promise<Record<string, unknown>>((resolve) => {
      const label = "All targets illegal";
      const started = performance.now();
      const isVisible = (element: Element): boolean => {
        const r = element.getBoundingClientRect();
        const style = getComputedStyle(element);
        return r.width > 0 && r.height > 0 && style.display !== "none"
          && style.visibility !== "hidden" && Number(style.opacity) > 0;
      };
      const measure = (): Record<string, unknown> => {
        const entries = Array.from(document.querySelectorAll<HTMLElement>("[data-stack-entry]"));
        const greyEntries = entries.filter((entry) => (entry.textContent?.includes(label) ?? false)
          || Array.from(entry.children).some((child) => child instanceof HTMLElement
            && getComputedStyle(child).filter.includes("grayscale(1)")));
        const noticeEl = document.querySelector<HTMLElement>("[data-targets-illegal-notice]");
        const statusTexts = Array.from(document.querySelectorAll<HTMLElement>('[role="status"]'))
          .map((element) => element.textContent ?? "");
        return {
          greyCount: greyEntries.length,
          noticePresent: noticeEl !== null,
          noticeText: noticeEl?.textContent?.trim() ?? "",
          statusTexts,
        };
      };
      const tick = () => {
        const noticeEl = document.querySelector<HTMLElement>("[data-targets-illegal-notice]");
        if (!noticeEl || !isVisible(noticeEl)) {
          if (performance.now() - started > 15_000) {
            resolve({ timedOut: true });
            return;
          }
          requestAnimationFrame(tick);
          return;
        }
        const menuButton = Array.from(document.querySelectorAll<HTMLButtonElement>("button"))
          .find((button) => button.getAttribute("aria-label") === "Game menu"
            || button.title === "Game menu");
        if (menuButton) menuButton.click();
        const waitForSettings = () => {
          const settingsButton = Array.from(document.querySelectorAll<HTMLButtonElement>(
            "[data-game-menu-anchor] button",
          )).find((button) => button.textContent?.trim() === "Settings");
          if (!settingsButton) {
            if (performance.now() - started > 15_000) {
              resolve({ ...measure(), timedOut: true });
              return;
            }
            requestAnimationFrame(waitForSettings);
            return;
          }
          settingsButton.click();
          const waitForDialog = () => {
            const dialog = document.querySelector<HTMLElement>('[role="dialog"]');
            if (!dialog) {
              if (performance.now() - started > 15_000) {
                resolve({ ...measure(), timedOut: true });
                return;
              }
              requestAnimationFrame(waitForDialog);
              return;
            }
            const currentNotice = document.querySelector<HTMLElement>("[data-targets-illegal-notice]");
            if (!currentNotice) {
              resolve({
                ...measure(),
                present: false,
                hitInsideNotice: false,
                inDialog: false,
                dialogName: null,
                timedOut: false,
              });
              return;
            }
            const span = Array.from(currentNotice.querySelectorAll<HTMLElement>("span"))
              .find((element) => element.textContent?.trim() === label);
            const target = span ?? currentNotice;
            const r = target.getBoundingClientRect();
            const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
            const dialogEl = hit?.closest('[role="dialog"]') ?? null;
            const labelledBy = dialogEl?.getAttribute("aria-labelledby");
            const dialogName = labelledBy ? document.getElementById(labelledBy)?.textContent ?? null : null;
            resolve({
              ...measure(),
              present: true,
              hitInsideNotice: hit !== null && currentNotice.contains(hit),
              inDialog: dialogEl !== null,
              dialogName,
              timedOut: false,
            });
          };
          requestAnimationFrame(waitForDialog);
        };
        requestAnimationFrame(waitForSettings);
      };
      requestAnimationFrame(tick);
    });
  });
  await passPriority(page);
  const result = await page.evaluate(() => {
    const scope = window as unknown as { __e27ReducedProbe?: Promise<Record<string, unknown>> };
    if (!scope.__e27ReducedProbe) throw new Error("no reduced-motion probe installed");
    return scope.__e27ReducedProbe;
  }) as {
    timedOut?: boolean; greyCount?: number; noticePresent?: boolean; noticeText?: string;
    statusTexts?: string[]; present?: boolean; hitInsideNotice?: boolean; inDialog?: boolean;
    dialogName?: string | null;
  };
  expect(result.timedOut, "the reduced-motion notice and Settings opened").toBe(false);
  expect(result.greyCount, "no grey card under reduced motion").toBe(0);
  expect(result.noticePresent).toBe(true);
  expect(result.noticeText).toContain("All targets illegal");
  const combined = (result.statusTexts ?? []).join("\n");
  const occurrences = combined.match(/all targets illegal/gi)?.length ?? 0;
  expect(occurrences, "the status region has the text exactly once").toBe(1);
  expect(combined).toMatch(/lightning bolt: all targets illegal/i);
  expect(result.present).toBe(true);
  expect(result.hitInsideNotice).toBe(false);
  expect(result.inDialog).toBe(true);
  expect(result.dialogName).toBe("Settings");
});

test("7. clears at once: undo during the hold removes the grey card", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await load(page, SCENE_BOARDS["prodigal-ability"](), { speed: 2, effectsPacing: 2 });
  await activateProdigal(page, 101, 150, false);
  await expect.poll(async () => liveStackCount(page), { timeout: 30_000 }).toBe(1);
  await castAt(page, 10, 150, 2);
  await expect.poll(async () => liveStackCount(page), { timeout: 30_000 }).toBe(2);
  await passTo(page, 1);
  await startTrace(page);
  await passPriority(page);
  await waitForGreyLabel(page);
  const undo = page.locator("[data-undo-button]");
  await expect(undo).toBeVisible({ timeout: 10_000 });
  await activate(undo, false);
  await waitForGreyGone(page);
  await expect.poll(async () => liveStackCount(page), { timeout: 10_000 }).toBe(0);
  await expect(page.locator("[data-stack-entry]")).toHaveCount(0, { timeout: 10_000 });
  await expect(page.locator('[data-permanent-card="150"]').first()).toBeVisible({ timeout: 10_000 });
  await expect(page.locator('[data-hand-card][data-object-id="10"]')).toBeVisible({ timeout: 10_000 });
  const sorcerer = page.locator('[data-permanent-card="101"]').first();
  await expect(sorcerer).toBeVisible({ timeout: 10_000 });
  await expect.poll(async () => sorcerer.getAttribute("data-tap-angle"), { timeout: 10_000 }).toBeNull();
  const trace = await readTrace(page);
  const greys = greySamples(trace);
  expect(greys.length).toBeGreaterThan(0);
  const undoMarks = trace.marks.filter((mark) => mark.kind === "undo-click" && mark.value === "grey");
  expect(undoMarks.length, "Undo was pressed while the grey card was on screen").toBeGreaterThan(0);
  const undoMark = undoMarks[undoMarks.length - 1];
  const gone = trace.samples.find((sample) => sample.t >= undoMark.t && sample.greyIds.length === 0);
  expect(gone, "the grey card left after Undo").toBeDefined();
  expect(gone!.t - undoMark.t, "the grey card cleared at once on Undo").toBeLessThan(500);
});
