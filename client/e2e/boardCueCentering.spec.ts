/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import { dblclickVisibleHandCard } from "./handCardClick.ts";

// A four-seat Lightning Bolt choosing its target, exported by the real engine.
// The cases below stage other prompts on top of this saved game and judge where they land.
interface SavedObject { name: string; mana_cost: unknown; card_types: unknown }
interface TargetSave {
  state: {
    objects: Record<string, SavedObject & { controller: number; owner: number }>;
    players: { hand: number[] }[];
    waiting_for: { data: { player: number; pending_cast: { object_id: number; ability: { controller: number } } } };
  };
}
const save = JSON.parse(readFileSync(new URL("./fixtures/gameChromeTargetSave.json", import.meta.url), "utf8")) as TargetSave;
const objects = Object.values(save.state.objects);
const database = Object.fromEntries(objects.map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

async function openSave(page: Page, fixture: unknown, options: { cards?: unknown; preferences?: Record<string, unknown>; motion?: boolean } = {}) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: options.cards ?? database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((extra) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, boardBackground: "none", logPanelLastChoice: "closed",
        ...extra,
      },
    }));
  }, options.preferences ?? {});
  await page.emulateMedia({ reducedMotion: options.motion ? "no-preference" : "reduce" });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(fixture));
  await page.getByRole("button", { name: "Load", exact: true }).click();
}

// The game column excludes the docked log. Within it, the battlefield also
// excludes side tracks (stack and rail). The portal publishes the latter.
const SIZES = [[1920, 1080], [3840, 2160], [1180, 820], [1024, 768]] as const;

const boardEdges = (page: Page) => page.evaluate(() => {
  const board = document.querySelector('[data-flex-zone="battlefield"]')!.getBoundingClientRect();
  const portal = document.querySelector<HTMLElement>("[style*='--game-board-left']");
  return {
    publishedLeft: portal ? Number.parseFloat(portal.style.getPropertyValue("--game-board-left")) - board.left : Number.NaN,
    publishedRight: portal ? Number.parseFloat(portal.style.getPropertyValue("--game-board-right")) - (window.innerWidth - board.right) : Number.NaN,
    logWidth: window.innerWidth - document.querySelector("[data-game-board-column]")!.getBoundingClientRect().right,
  };
});

/** How far the cue's centre sits from the board column's; `text` picks the match that carries it. */
const offBoard = (page: Page, cue: string, text?: string) => page.evaluate(({ cue, text }) => {
  const board = document.querySelector('[data-flex-zone="battlefield"]')!.getBoundingClientRect();
  const match = Array.from(document.querySelectorAll(cue)).find((element) => !text || element.textContent?.includes(text));
  const box = match?.getBoundingClientRect();
  return box ? box.left + box.width / 2 - (board.left + board.width / 2) : Number.NaN;
}, { cue, text });

// The prompt under test can sit under a host that covers the window, so the
// log's controls are driven by dispatching their click: what is judged is
// where the cue lands, not whether a mouse could reach the menu through it.
async function setLog(page: Page, open: boolean) {
  const log = page.getByRole("region", { name: "Game log panel", exact: true });
  if ((await log.isVisible()) === open) return;
  if (open) {
    await page.getByRole("button", { name: "Game menu", exact: true }).dispatchEvent("click");
    await page.getByRole("button", { name: "Open Game Log", exact: true }).dispatchEvent("click");
    await expect(log).toBeVisible();
  } else {
    await log.getByRole("button", { name: "Close game log", exact: true }).dispatchEvent("click");
    await expect(log).toBeHidden();
  }
}

// The precondition of every "log open" step: the log is really docked beside the
// board (the board column ends 320px short of the window), not merely toggled.
const expectDocked = (page: Page) => expect.poll(async () => (await boardEdges(page)).logWidth).toBeGreaterThanOrEqual(300);
const expectUndocked = (page: Page) => expect.poll(async () => (await boardEdges(page)).logWidth).toBe(0);
// The page publishes exactly the board's edges (relative to the window) on the portal.
const expectPublished = (page: Page) => expect.poll(async () => {
  const { publishedLeft, publishedRight } = await boardEdges(page);
  return [Math.round(publishedLeft), Math.round(publishedRight)];
}).toEqual([0, 0]);

// Fireball ({X}{R}, printed) in player 0's hand with eight Mountains, at the main
// phase with an empty stack, built the way the stack-review spec builds its
// pre-cast boards: the engine, not the test, opens the Choose X prompt when the
// card is played (CR 601.2b).
type CardExport = Record<string, unknown> & {
  name: string; mana_cost: unknown; card_type: unknown; abilities: unknown[]; power: unknown; toughness: unknown;
  color_identity?: string[]; keywords?: unknown[]; triggers?: unknown[];
};
const cardExport = (key: string) => JSON.parse(readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8")
  .split("\n").find((line) => line.startsWith(`{"key":${JSON.stringify(key)},`))!).card as CardExport;
const contract = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as {
  data: { state: Record<string, unknown> & { players: { id: number; hand: number[] }[] } };
};

/** Player 0 at the main phase with an empty stack: `hand` cards, `lands` on the battlefield and `library` (top first). */
function castBoard(hand: CardExport[], lands: CardExport[], library: CardExport[] = []) {
  const fixed = (value: unknown) => (value as { value?: number } | null)?.value ?? null;
  const object = (id: number, zone: "Hand" | "Battlefield" | "Library", card: CardExport) => ({
    id, card_id: id, owner: 0, controller: 0, name: card.name, zone, timestamp: id,
    entered_battlefield_turn: zone === "Battlefield" ? 0 : null,
    tapped: false, face_down: false, flipped: false, transformed: false, damage_marked: 0, dealt_deathtouch_damage: false,
    attached_to: null, attachments: [], counters: {}, is_commander: false, loyalty: null,
    keywords: card.keywords ?? [], base_keywords: card.keywords ?? [], trigger_definitions: [], replacement_definitions: [], static_definitions: [],
    card_types: card.card_type, mana_cost: card.mana_cost, abilities: card.abilities,
    power: fixed(card.power), base_power: fixed(card.power), toughness: fixed(card.toughness), base_toughness: fixed(card.toughness),
    color: zone === "Battlefield" ? [] : card.color_identity ?? [], base_color: zone === "Battlefield" ? [] : card.color_identity ?? [],
    ...(card.triggers ? { trigger_definitions: card.triggers, base_trigger_definitions: card.triggers } : {}),
  });
  const handIds = hand.map((_, index) => 2 + index);
  const landIds = lands.map((_, index) => 50 + index);
  const libraryIds = library.map((_, index) => 80 + index);
  // The opponent has cards to draw, so passing the turn to them does not end the game.
  const opponentLibraryIds = [90, 91];
  const objects = [
    ...hand.map((card, index) => object(handIds[index], "Hand", card)),
    ...lands.map((card, index) => object(landIds[index], "Battlefield", card)),
    ...library.map((card, index) => object(libraryIds[index], "Library", card)),
    ...opponentLibraryIds.map((id) => ({ ...object(id, "Library", cardExport("mountain")), owner: 1, controller: 1 })),
  ];
  const state = contract.data.state;
  const cards = Object.fromEntries([...hand, ...lands, ...library].map((card) => [card.name.toLowerCase(), card]));
  return {
    state: {
      ...state,
      log_player_names: ["Howard", "Chandra"],
      players: state.players.map((player) => player.id === 0 ? { ...player, hand: handIds, library: libraryIds } : { ...player, library: opponentLibraryIds }),
      objects: Object.fromEntries(objects.map((entry) => [entry.id, entry])),
      battlefield: landIds, next_object_id: 101, next_timestamp: 101, command_zone: [], stack: [],
      priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
      // Hold the board at human priority, as the stack-review boards do.
      priority_passing_modes: { 0: "FullControl" },
    },
    cards,
    handIds,
  };
}

/**
 * Loads a cast board at 1920x1080 (where the hand is clear) and plays hand card `index`
 * until `landed` shows: a play the board receives before it settles is dropped.
 */
async function playFromBoard(page: Page, board: ReturnType<typeof castBoard>, landed: Locator, index = 0) {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await openSave(page, board.state, { cards: board.cards, preferences: { priorityPassingMode: "FullControl" } });
  const hand = page.locator(`[data-hand-card][data-object-id='${board.handIds[index]}']`);
  await expect(hand).toBeVisible({ timeout: 30_000 });
  // A desktop click selects a hand card; a double click plays it.
  await expect(async () => {
    if (!await landed.isVisible() && await hand.isVisible()) await dblclickVisibleHandCard(page, hand);
    await expect(landed).toBeVisible({ timeout: 3_000 });
  }).toPass({ timeout: 30_000 });
}

function gameOverSave(): TargetSave {
  const result = structuredClone(save);
  (result.state as unknown as { waiting_for: unknown }).waiting_for = { type: "GameOver", data: { winner: 0 } };
  return result;
}

for (const [width, height] of SIZES) {
  test(`the Choose X prompt centres on the board, with the log closed, open and closed again, at ${width}x${height}`, async ({ page }) => {
    // Fireball's printed {X}: the engine asks for X when the card is played (CR 601.2b).
    const fireball = cardExport("fireball");
    const mountain = cardExport("mountain");
    const prompt = ".fixed.bottom-0.z-40.justify-center > *";
    const title = "Choose a value for X";
    // Play the card until the ENGINE asks for X; the prompt is then judged at the case's size.
    await playFromBoard(
      page, castBoard([fireball], Array.from({ length: 8 }, () => mountain)),
      page.locator(prompt).filter({ hasText: title }),
    );
    await page.setViewportSize({ width, height });
    await setLog(page, false);
    await expectUndocked(page);
    await expectPublished(page);
    await expect.poll(() => offBoard(page, prompt, title)).toBeCloseTo(0, 0);
    // No resize in between: the prompt follows the board as the log docks.
    await setLog(page, true);
    await expectDocked(page);
    await expectPublished(page);
    await expect.poll(() => offBoard(page, prompt, title)).toBeCloseTo(0, 0);
    await setLog(page, false);
    await expectUndocked(page);
    await expectPublished(page);
    await expect.poll(() => offBoard(page, prompt, title)).toBeCloseTo(0, 0);
  });
}

for (const [width, height] of SIZES) {
  test(`the Review Board strip centres on the board with the log docked, closed and docked again at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await openSave(page, gameOverSave());
    await page.getByRole("button", { name: "View Board", exact: true }).click({ timeout: 30_000 });
    const strip = "[role=region][aria-label='Game over: reviewing the board']";
    await expect(page.locator(strip)).toBeVisible();
    // A finished game opens the log by itself, so the strip first appears beside it.
    await expectDocked(page);
    await expectPublished(page);
    await expect.poll(() => offBoard(page, strip)).toBeCloseTo(0, 0);
    await setLog(page, false);
    await expectUndocked(page);
    await expectPublished(page);
    await expect.poll(() => offBoard(page, strip)).toBeCloseTo(0, 0);
    await setLog(page, true);
    await expectDocked(page);
    await expectPublished(page);
    await expect.poll(() => offBoard(page, strip)).toBeCloseTo(0, 0);
    // A result title as long as a long translation or name: the strip keeps its
    // width cap, so it stays on the board and clear of the game menu button.
    const injected = await page.evaluate((text) => {
      const title = document.querySelector("[role=region][aria-label='Game over: reviewing the board'] span");
      if (title) title.textContent = text;
      return title?.textContent?.length ?? 0;
    }, "A very long result title for a very long match between many players ".repeat(5));
    expect(injected).toBeGreaterThan(300);
    const menu = (await page.getByRole("button", { name: "Game menu", exact: true }).boundingBox())!;
    await expect.poll(() => page.evaluate(({ strip, menuRight }) => {
      const board = document.querySelector('[data-flex-zone="battlefield"]')!.getBoundingClientRect();
      const box = document.querySelector(strip)!.getBoundingClientRect();
      const screenScale = Number.parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--screen-scale")) || 1;
      return {
        clearOfMenu: box.left >= menuRight,
        insideBoard: box.left >= board.left && box.right <= board.right + 0.5,
        centred: Math.abs(box.left + box.width / 2 - (board.left + board.width / 2)) <= 1,
        // The cap is what holds the strip: it is exactly the board's width less 7rem (112px) at the
        // viewport's screen scale (the menu trigger it clears zooms with it), not the window's.
        capped: Math.abs(box.width - (board.width - 112 * screenScale)) <= 1,
      };
    }, { strip, menuRight: menu.x + menu.width })).toEqual({ clearOfMenu: true, insideBoard: true, centred: true, capped: true });
  });
}

// Cues that a browser spec cannot raise (a turn banner, a toast, an emote, a
// reveal: they need a live multiplayer session or UI-only events; restoring a
// saved game resets the revealed set) use the same two edges through
// `game-board-x` or `game-board-center-x`. The Un-card overlay is mounted all
// game and uses `game-board-x`: its box is the board's width, beside the docked
// log, with the log closed, and once the window narrows past the point where
// the log docks under the board. The Review Board strip uses
// `game-board-center-x` and the Choose X panel `game-board-x` above.
test("an always-mounted board cue spans exactly the board as the log docks, closes and the window narrows", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await openSave(page, save);
  const cue = "[data-testid='un-action-overlay']";
  await expect(page.locator(cue)).toBeAttached({ timeout: 30_000 });
  const band = () => page.evaluate((cue) => {
    const board = document.querySelector('[data-flex-zone="battlefield"]')!.getBoundingClientRect();
    const box = document.querySelector(cue)?.getBoundingClientRect();
    return box ? { left: box.left - board.left, right: box.right - board.right } : null;
  }, cue);
  await expect.poll(band).toEqual({ left: 0, right: 0 });
  await setLog(page, true);
  await expectDocked(page);
  await expectPublished(page);
  await expect.poll(band).toEqual({ left: 0, right: 0 });
  await page.setViewportSize({ width: 1180, height: 820 });
  await expect.poll(band).toEqual({ left: 0, right: 0 });
  // Below the docking width the log sits under the board: the board spans the window again.
  await page.setViewportSize({ width: 900, height: 700 });
  const log = page.getByRole("region", { name: "Game log panel", exact: true });
  await expect(log).toBeVisible();
  await expectUndocked(page);
  await expectPublished(page);
  await expect.poll(async () => {
    const [logBox, boardBox] = await Promise.all([log.boundingBox(), page.locator("[data-game-board-column]").boundingBox()]);
    return Math.abs(logBox!.y - (boardBox!.y + boardBox!.height)) <= 1;
  }).toBe(true);
  await expect.poll(band).toEqual({ left: 0, right: 0 });
  await setLog(page, false);
  await expect.poll(band).toEqual({ left: 0, right: 0 });
});

// The reveal row is raised by the engine: Lead the Stampede looks at the top five
// cards and reveals them for the duration of the choice (`revealed_cards`). The
// row's band spans the board, its strip sits on the board's middle and inside its
// edges, and a board too narrow for five cards shrinks them keeping their shape.
for (const [width, height] of [...SIZES, [420, 800]] as const) {
  test(`the reveal row sits on the board's middle and keeps its cards' shape at ${width}x${height}`, async ({ page }) => {
    const forest = cardExport("forest");
    const mountain = cardExport("mountain");
    const bears = cardExport("grizzly bears");
    // Play the spell until it is on the stack; passing priority resolves it and the engine asks which creatures to take.
    await playFromBoard(
      page, castBoard([cardExport("lead the stampede")], [forest, forest, forest], [bears, mountain, bears, mountain, mountain, mountain]),
      page.locator("[data-stack-entry]"),
    );
    await page.keyboard.press("Space");
    await page.setViewportSize({ width, height });
    const row = () => page.evaluate(() => {
      const board = document.querySelector('[data-flex-zone="battlefield"]')?.getBoundingClientRect();
      const band = document.querySelector("svg.text-amber-300")?.closest(".fixed");
      const strip = band?.firstElementChild?.getBoundingClientRect();
      const box = band?.getBoundingClientRect();
      if (!board || !strip || !box) return null;
      const cards = Array.from(band!.querySelectorAll(".ring-2")).map((card) => card.getBoundingClientRect());
      return {
        stripOff: Math.round(strip.left + strip.width / 2 - (board.left + board.width / 2)),
        inside: strip.left >= board.left - 0.5 && strip.right <= board.right + 0.5,
        bandLeft: Math.round(box.left - board.left),
        bandRight: Math.round(box.right - board.right),
        count: cards.length,
        // Every card keeps the 72:100 shape of the printed card, however far it shrinks.
        shaped: cards.every((card) => Math.abs(card.width / card.height - 0.72) <= 0.01),
        narrowest: Math.min(...cards.map((card) => card.width)),
      };
    });
    await expect.poll(row, { timeout: 30_000 }).not.toBeNull();
    const placed = { stripOff: 0, inside: true, bandLeft: 0, bandRight: 0, count: 5, shaped: true };
    if (width >= 1024) {
      await setLog(page, false);
      await expectUndocked(page);
      await expect.poll(row).toMatchObject(placed);
      await setLog(page, true);
      await expectDocked(page);
      await expectPublished(page);
    }
    await expect.poll(row).toMatchObject(placed);
    // The narrow case really does shrink the cards (72px is their full width), so the shape check is not vacuous.
    if (width === 420) expect((await row())!.narrowest).toBeLessThan(70);
  });
}

// The turn banner is raised by the engine's TurnStarted event: passing the turn
// with the dimming and light ray playing at full motion. The ray scales past its
// resting width; what is visible of it (its box cut by every clipping ancestor)
// must stay on the board, while the dimming covers the whole window. The
// headline punches in from a scale that fits the board, so its painted box
// stays on the board in every frame.
// One sampled frame of the banner: the ray's boxes, the board's edges, the dimming and the headline's glyphs.
type RayFrame = {
  headline: boolean; text: string; scale: number; lineWidth: number; subtitle: boolean; titleLeft: number; titleRight: number; titleRawLeft: number; titleRawRight: number;
  visibleLeft: number; visibleRight: number;
  rayLeft: number; rayRight: number; boardLeft: number; boardRight: number; dimWidth: number; viewport: number;
};

// The headline punches in from the largest scale, up to 1.6x, at which it still fits the board (a name too long for
// the board at 1.6x starts smaller), then settles to 1x. Each frame records the headline's rendered scale (its computed
// transform), so the glyphs' resting width is their box over it, and the headline's painted box (the glyphs' own box,
// as the browser lays it out) must be on the board in every frame, not only once settled.
const PUNCH_IN_SCALE = 1.6;
// The measuring of the fit rounds the widths it compares to whole pixels, so a headline's punch-in may start this far
// over the ratio of its line to its glyphs' box.
const FIT_TOLERANCE = 0.03;

// A game's id seeds which planeswalker sits where, so a case pins the id (the page's `crypto.randomUUID`) to choose its
// names: these ids seat Elspeth, whose "ELSPETH'S TURN" is among the longest headlines, or Jace, one of the shortest, as
// the opponent of a two-seat game, and Karn, Ajani and Elspeth as the opponents of a four-seat game.
const BANNER_CASES = [
  { players: 2, label: "two seats, a long name", gameId: "00000000-0000-4000-8000-000000000000", headlines: ["YOUR TURN", "ELSPETH'S TURN"], sizes: [[1024, 768], [1920, 1080]] },
  { players: 2, label: "two seats, a short name", gameId: "00000000-0000-4000-8000-000000000003", headlines: ["YOUR TURN", "JACE'S TURN"], sizes: [[1024, 768], [1920, 1080]] },
  // Three AI turns play out before the cycle returns to the player, so this case waits for the three opponents' headlines
  // (the two-seat cases see "YOUR TURN") and runs at the narrow size, where a long name's punch-in has to narrow.
  { players: 4, label: "four seats", gameId: "00000000-0000-4000-8000-000000000007", headlines: ["KARN'S TURN", "AJANI'S TURN", "ELSPETH'S TURN"], sizes: [[1024, 768]] },
] as const;

/** The four-seat target save with its pending Lightning Bolt cancelled by the player, so the game is at priority to pass the turn. */
async function cancelPendingCast(page: Page) {
  await page.getByRole("button", { name: /cancel/i }).first().click({ timeout: 30_000 });
}

for (const banner of BANNER_CASES) {
  for (const [width, height] of banner.sizes) {
    test(`the turn banner's light ray and headline stay on the board throughout its animation, the dimming over the window, ${banner.label} at ${width}x${height}`, async ({ page }) => {
      test.setTimeout(banner.players === 2 ? 120_000 : 300_000);
      await page.setViewportSize({ width, height });
      await page.addInitScript((gameId) => {
        Object.defineProperty(crypto, "randomUUID", { configurable: true, value: () => gameId });
      }, banner.gameId);
      const mountain = cardExport("mountain");
      const board = castBoard([], [mountain], [mountain, mountain]);
      if (banner.players === 2) {
        await openSave(page, board.state, {
          cards: board.cards, motion: true,
          preferences: { priorityPassingMode: "FullControl", animationSpeedMultiplier: 1, logPanelLastChoice: "open" },
        });
      } else {
        await openSave(page, save, {
          motion: true,
          preferences: { priorityPassingMode: "FullControl", animationSpeedMultiplier: 1, logPanelLastChoice: "open" },
        });
        await cancelPendingCast(page);
      }
      await expect(page.getByTestId("player-area-0")).toBeVisible({ timeout: 30_000 });
      await expectDocked(page);
      // Sample every frame the banner is up: the ray's visible box, the board and the dimming.
      await page.evaluate(() => {
        const frames: RayFrame[] = [];
        (window as unknown as { __rayFrames: RayFrame[] }).__rayFrames = frames;
        const sample = () => {
          const ray = Array.from(document.querySelectorAll<HTMLElement>("[role=status] div"))
            .find((element) => element.style.background.includes("radial-gradient("));
          const dim = document.querySelector<HTMLElement>("[role=status] .bg-black\\/60");
          const column = document.querySelector('[data-flex-zone="battlefield"]');
          if (ray && dim && column) {
            const box = ray.getBoundingClientRect();
            let left = box.left, right = box.right;
            for (let ancestor = ray.parentElement; ancestor; ancestor = ancestor.parentElement) {
              if (getComputedStyle(ancestor).overflowX !== "visible") {
                const clip = ancestor.getBoundingClientRect();
                left = Math.max(left, clip.left);
                right = Math.min(right, clip.right);
              }
            }
            const edges = column.getBoundingClientRect();
            // The status holds the "TURN N" subtitle and, after it, the player-turn headline
            // ("YOUR TURN" or "<seat>'S TURN"): the headline is the one that plays the punch-in.
            const spans = Array.from(document.querySelectorAll("[role=status] span"));
            const label = spans.find((span) => /^(your turn|.+'s turn)$/i.test(span.textContent?.trim() ?? ""));
            const subtitle = spans.some((span) => /^turn \d+$/i.test(span.textContent?.trim() ?? ""));
            const glyphs = document.createRange();
            if (label) glyphs.selectNodeContents(label);
            const title = label ? glyphs.getBoundingClientRect() : undefined;
            // What of the glyphs is visible: their box cut by every clipping ancestor, as for the ray.
            let titleLeft = title?.left ?? 0, titleRight = title?.right ?? 0;
            for (let ancestor = label?.parentElement ?? null; ancestor; ancestor = ancestor.parentElement) {
              if (getComputedStyle(ancestor).overflowX !== "visible") {
                const clip = ancestor.getBoundingClientRect();
                titleLeft = Math.max(titleLeft, clip.left);
                titleRight = Math.min(titleRight, clip.right);
              }
            }
            const scale = label ? new DOMMatrixReadOnly(getComputedStyle(label).transform).a : 0;
            frames.push({
              headline: Boolean(title && title.width > 0), text: (label?.textContent ?? "").trim().toUpperCase(), scale, subtitle,
              lineWidth: label instanceof HTMLElement ? label.offsetWidth : 0,
              titleLeft, titleRight, titleRawLeft: title?.left ?? 0, titleRawRight: title?.right ?? 0,
              visibleLeft: left, visibleRight: right, rayLeft: box.left, rayRight: box.right,
              boardLeft: edges.left, boardRight: edges.right, dimWidth: dim.getBoundingClientRect().width, viewport: window.innerWidth,
            });
          }
          requestAnimationFrame(sample);
        };
        sample();
      });
      // Passing the turn starts the next seat's, and the engine flashes the banner. Keep passing (each turn
      // starts a banner) until the ray has been seen past the board (the frame only its clip keeps on the
      // board) and every headline the case seats has played its punch-in.
      let seen = 0;
      await expect.poll(async () => {
        const state = await page.evaluate(() => {
          const sampledFrames = (window as unknown as { __rayFrames: RayFrame[] }).__rayFrames;
          const headlines = new Set(sampledFrames.filter((frame) => frame.headline).map((frame) => frame.text));
          // A fitted name can already fill the line at 1x. In that case
          // require the inward part of the punch instead of impossible growth.
          const punched = [...headlines].filter((text) => sampledFrames.some((frame) =>
            frame.text === text && (frame.scale >= 1.05 || (
              frame.scale < 0.99 && frame.scale >= 0.95 &&
              frame.lineWidth * frame.scale < (frame.titleRawRight - frame.titleRawLeft) * 1.05
            ))));
          // ... and it was seen settled, which the assertions measure its resting width from.
          const settled = [...headlines].filter((text) => sampledFrames.some((frame) => frame.text === text && Math.abs(frame.scale - 1) <= 0.01));
          return {
            count: sampledFrames.length,
            overshoots: sampledFrames.some((frame) => frame.rayRight > frame.boardRight + 1 || frame.rayLeft < frame.boardLeft - 1),
            headlines: [...headlines],
            punched,
            settled,
          };
        });
        // No new frames since the last look means no banner is playing: done once the ray was seen past the board
        // and every seat's headline has been seen punching in (the whole animation has then been sampled), otherwise
        // pass again: a slow runner can drop the few frames at the start of a punch-in.
        const idle = state.count === seen;
        seen = state.count;
        if (idle && state.overshoots && banner.headlines.every((text) => state.punched.includes(text) && state.settled.includes(text))) return true;
        // A banner with no headline at all is done too: the assertions below fail on it instead of this wait.
        if (idle && state.count > 0 && state.headlines.length === 0) return true;
        if (idle) await page.getByRole("button", { name: /pass turn/i }).first().click({ timeout: 2_000 }).catch(() => {});
        return false;
      }, { timeout: banner.players === 2 ? 100_000 : 240_000, intervals: [1_000] }).toBe(true);
      const frames = await page.evaluate(() => (window as unknown as { __rayFrames: RayFrame[] }).__rayFrames);
      // The ray really does overshoot the board while it plays, so only its clip keeps it there.
      expect(frames.some((frame) => frame.rayRight > frame.boardRight + 1 || frame.rayLeft < frame.boardLeft - 1)).toBe(true);
      expect(frames.every((frame) => frame.visibleLeft >= frame.boardLeft - 0.5 && frame.visibleRight <= frame.boardRight + 0.5)).toBe(true);
      // ... and it bursts from the board's middle: a ray centred on the window would be cut by the same clip.
      const rayOffCentre = frames.map((frame) => Math.abs((frame.rayLeft + frame.rayRight) / 2 - (frame.boardLeft + frame.boardRight) / 2));
      expect(Math.max(...rayOffCentre), "light ray midpoint off the board's midpoint").toBeLessThanOrEqual(1);
      // The dimming still covers the window, the docked log included.
      expect(frames.every((frame) => frame.dimWidth >= frame.viewport - 1)).toBe(true);
      // The production event supplies a turn number, so the "TURN N" subtitle is on screen too, and the headline
      // is found beside it in every frame of the banner (a missing one has no bounds).
      expect(frames.some((frame) => frame.subtitle)).toBe(true);
      expect(frames.every((frame) => frame.headline)).toBe(true);
      expect(frames.every((frame) => frame.titleRight - frame.titleLeft > 0)).toBe(true);
      // Never scaled past the punch-in's 1.6x. The painted box of the glyphs is on the board in EVERY frame, the
      // punch-in's included, and a frame at scale 1 is settled and strictly inside it.
      expect(frames.every((frame) => frame.scale <= PUNCH_IN_SCALE + 0.01)).toBe(true);
      expect(frames.every((frame) => frame.titleRawLeft >= frame.boardLeft - 0.5 && frame.titleRawRight <= frame.boardRight + 0.5)).toBe(true);
      const settled = frames.filter((frame) => Math.abs(frame.scale - 1) <= 0.01);
      expect(settled.length).toBeGreaterThan(10);
      expect(settled.every((frame) => frame.titleLeft >= frame.boardLeft - 0.5 && frame.titleRight <= frame.boardRight + 0.5)).toBe(true);
      // ... and sits on the board's middle, not the window's: with the log docked the two are 160 px apart, and on a
      // wide board a headline centred on the window would still be inside the board.
      const offCentre = settled.map((frame) => Math.abs((frame.titleRawLeft + frame.titleRawRight) / 2 - (frame.boardLeft + frame.boardRight) / 2));
      expect(Math.max(...offCentre), "settled headline midpoint off the board's midpoint").toBeLessThanOrEqual(1);
      // Each seat's headline punched in, and started at the scale that fits the board: as far as 1.6x where it has
      // the room, less where it has not (so the long name's punch-in is narrower than the short one's).
      for (const text of banner.headlines) {
        const own = frames.filter((frame) => frame.text === text);
        expect(own.length, text).toBeGreaterThan(0);
        const rest = own.find((frame) => Math.abs(frame.scale - 1) <= 0.01);
        expect(rest, `${text} settled`).toBeDefined();
        const restingWidth = (rest!.titleRawRight - rest!.titleRawLeft) / rest!.scale;
        // The headline is a block filling its line, so its layout width is the line it has to fit (the gutters included).
        const fitScale = Math.max(1, Math.floor(rest!.lineWidth / restingWidth * 100) / 100);
        const peak = Math.max(...own.map((frame) => frame.scale));
        // Never started past the scale that fits its line (a name too long for the board at 1.6x starts smaller), and
        // punched in at least half-way to it, so a short name keeps its punch-in too.
        expect(peak, `${text} punch-in within its line`).toBeLessThanOrEqual(Math.min(PUNCH_IN_SCALE, fitScale) + FIT_TOLERANCE);
        expect(peak, `${text} punch-in`).toBeGreaterThanOrEqual(1 + (Math.min(PUNCH_IN_SCALE, fitScale) - 1) * 0.5);
      }
    });
  }
}
