/// <reference lib="dom" />
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect, test, type Page } from "@playwright/test";

// No app imports: this spec is also checked by the DOM-less Node TS project.
// In Customize Layout the seam between the lands and support columns is a
// resize grip. A real mouse or finger pressing it must move it; this spec
// presses it where a player would, without any style injected to clear the way.
type NativeState = Record<string, unknown> & { players: Array<Record<string, unknown> & { id: number }> };
const contract = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as { data: { state: NativeState } };
const objectContract = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/game_object.json", import.meta.url), "utf8")) as Record<string, unknown>;

const forest = {
  name: "Forest", mana_cost: { type: "NoCost" }, card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
};
// Not a printed card: it has no abilities, and the engine is only asked to restore it so
// that a noncreature, nonland permanent sits in the support column beside the lands.
const relic = {
  name: "Seam Test Relic", mana_cost: { type: "NoCost" }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
};
type PrintedCard = Pick<typeof forest, "name" | "mana_cost" | "card_type">;
const database = { forest, "seam test relic": relic };

function object(id: number, card: PrintedCard, owner: number, zone: string) {
  return {
    ...objectContract,
    id, card_id: id, owner, controller: owner, zone,
    name: card.name, base_name: card.name,
    card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
    power: null, base_power: null, toughness: null, base_toughness: null, loyalty: null, base_loyalty: null,
    color: [], base_color: [], keywords: [], base_keywords: [], abilities: [], base_abilities: [],
    trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
    replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1,
  };
}

function boardState(seats: number) {
  const native = contract.data.state;
  const template = native.players[0];
  let next = 1;
  const objects: Array<ReturnType<typeof object>> = [];
  const add = (card: PrintedCard, owner: number, zone: string) => {
    const made = object(next++, card, owner, zone);
    objects.push(made);
    return made.id;
  };
  const players = Array.from({ length: seats }, (_, id) => {
    add(forest, id, "Battlefield");
    add(relic, id, "Battlefield");
    return {
      ...template, id, graveyard: [],
      library: Array.from({ length: 5 }, () => add(forest, id, "Library")),
      hand: Array.from({ length: 6 }, () => add(forest, id, "Hand")),
    };
  });
  return {
    ...native,
    turn_number: 2, active_player: 0, phase: "PreCombatMain",
    players, seat_order: players.map((player) => player.id),
    objects: Object.fromEntries(objects.map((made) => [made.id, made])),
    battlefield: objects.filter((made) => made.zone === "Battlefield").map((made) => made.id),
    stack: [], exile: [], command_zone: [], next_object_id: next,
    priority_player: 0, priority_passing_modes: { 0: "FullControl" },
    waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

async function load(page: Page, seats: number) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((layout) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, boardBackground: "none",
        multiplayerBoardLayout: layout, multiplayerSplitLayoutNudgeDismissed: true, priorityPassingMode: "FullControl",
        logPanelLastChoice: "closed", dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
        masterVolume: 0, sfxVolume: 0, musicVolume: 0,
      },
    }));
  }, seats === 2 ? "focused" : "split");
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
}

async function openLog(page: Page) {
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Open Game Log", exact: true }).click();
  await expect(page.getByRole("region", { name: "Game log panel", exact: true })).toBeVisible();
}

/** Waits until the grip and every hand card have kept their rects for 15 frames: the fan settles after Customize Layout opens. */
const settled = (page: Page) => page.evaluate(() => new Promise<void>((resolve, reject) => {
  const read = () => Array.from(document.querySelectorAll("[data-flex-splitter='lands-support'], [data-flex-zone='playerHandRow'] [data-hand-card]"))
    .map((element) => { const r = element.getBoundingClientRect(); return [r.x, r.y, r.width, r.height].map((v) => v.toFixed(1)).join(","); }).join("|");
  const start = performance.now();
  let last = read();
  let same = 0;
  const tick = () => {
    const now = read();
    same = now === last ? same + 1 : 0;
    last = now;
    if (same >= 15) resolve();
    else if (performance.now() - start > 8000) reject(new Error("the hand fan and the grip never settled"));
    else requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
}));

/**
 * Where the seam's visible grip mark is, and what a press on it lands on: the topmost
 * element at the mark's top, centre and bottom. The mark is the one painted element
 * inside the handle (the handle itself is a wider, taller, transparent hit area).
 * A press on the mark is the seam's when the handle contains the topmost element there.
 */
const seamReading = (page: Page) => page.evaluate(() => {
  const handle = document.querySelector("[data-flex-splitter='lands-support']")!;
  const box = handle.getBoundingClientRect();
  const mark = handle.firstElementChild;
  if (mark === null) throw new Error("the grip has no painted mark");
  const bar = mark.getBoundingClientRect();
  const x = bar.x + bar.width / 2;
  const describe = (element: Element) => {
    const kinds = ["data-hand-card", "data-player-hand", "data-hand-lift", "data-flex-splitter", "data-player-bar-slot"]
      .filter((name) => element.hasAttribute(name) || element.closest(`[${name}]`) !== null);
    const zone = element.closest("[data-flex-zone]")?.getAttribute("data-flex-zone");
    return `${element.tagName.toLowerCase()}${zone ? ` in ${zone}` : ""}${kinds.length ? ` (${kinds.join(",")})` : ""}`;
  };
  const probe = (y: number) => {
    const chain = document.elementsFromPoint(x, y);
    const top = chain.length > 0 ? chain[0] : null;
    return {
      y, hits: top !== null && handle.contains(top), top: top ? describe(top) : "nothing",
      // What is in the way: a hand card (takes its own press), or the hand's strip (its empty box, which must not).
      card: top !== null && top.closest("[data-hand-card]") !== null,
      strip: top !== null && top.closest("[data-player-hand]") !== null && top.closest("[data-hand-card]") === null,
    };
  };
  // The first point down the whole handle (its invisible hit area reaches above the mark) that is the grip's.
  let free: number | null = null;
  for (let y = box.y + 4; y < box.y + box.height - 4 && free === null; y += 4) if (probe(y).hits) free = y;
  const lands = document.querySelector("[data-flex-zone='lands-col']")!.getBoundingClientRect();
  const support = document.querySelector("[data-flex-zone='support-col']")!.getBoundingClientRect();
  return {
    x, y: bar.y + bar.height / 2, markTop: bar.y, markHeight: bar.height, handleTop: box.y, handleHeight: box.height, free,
    top: probe(bar.y + bar.height * 0.15), centre: probe(bar.y + bar.height / 2), bottom: probe(bar.y + bar.height * 0.85),
    landsWidth: lands.width, supportWidth: support.width,
  };
});

// The seam is a control a player really reaches: with the transparent resting
// hand strip lying over the battlefield's lowest row, a press on the grip's visible
// mark must still be the grip's, at every size from a tablet to 1080p, with the game
// log closed and open. Those legs press the mark itself and fail when the strip is
// what lies over it, even if some unpainted part of the handle still takes a drag.
// At 3840x2160 the settled hand fan paints over the whole mark (same on main), so
// that size has its own test: it first requires that what covers the mark is a hand
// card (never the strip) and only then presses the handle's free hit area above the
// cards. The presses are real mouse events (the touch contexts only set the device
// flags), and no style is injected to clear the way.
const sizes = [
  [1024, 768, true], [1366, 1024, true], [1024, 1366, true], [1440, 900, false], [1920, 1080, false], [3840, 2160, false],
] as const;
for (const [width, height, touch] of sizes) {
  // Where the settled fan covers the whole mark, a press cannot start on it (a hand card takes it, by design).
  const fanCoversMark = width >= 3840;
  test.describe(`${width}x${height}${touch ? " touch" : ""}`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch });
    for (const log of ["closed", "open"] as const) {
      const title = fanCoversMark
        ? `a hand card covers the grip mark, and the grip's free hit area above the cards follows a drag with the log ${log}`
        : `the lands/support seam follows a drag from the grip's visible mark with the log ${log}`;
      test(title, async ({ page }, testInfo) => {
        await load(page, 2);
        if (log === "open") await openLog(page);
        await page.keyboard.press("Control+Shift+L");
        const splitter = page.locator("[data-game-board-column] [data-flex-splitter='lands-support']");
        await expect(splitter).toBeVisible();
        // Frames always go to the test's output (kept with the run's results); SEAM_FRAMES also copies them to a folder.
        const frame = async (name: string) => {
          const file = `${width}x${height}-${log}-${name}.png`;
          const body = await page.screenshot({ animations: "disabled" });
          await testInfo.attach(file, { body, contentType: "image/png" });
          if (process.env.SEAM_FRAMES) writeFileSync(join(process.env.SEAM_FRAMES, file), body);
        };
        const framed = (width === 1024 && height === 768) || (width === 1366 && height === 1024) || (width === 3840 && height === 2160);

        await settled(page);
        if (framed) await frame("before");
        const before = await seamReading(page);
        await testInfo.attach("seam before", { body: JSON.stringify(before), contentType: "application/json" });

        // Premise: the hand's strip never lies over the grip's mark (its empty box lets presses through), at its
        // top, centre or bottom. A hand card may: it keeps its own press. The message says whether some unpainted
        // part of the handle would still have taken a drag, which is what a weaker test would have started from.
        const marks = [before.top, before.centre, before.bottom];
        const stripped = marks.find((mark) => mark.strip);
        expect(stripped, `the hand strip lies over the visible grip mark (${stripped?.top}); the handle's unpainted part ${before.free === null ? "is covered too" : `would still take a press at y=${before.free}`}`).toBeUndefined();

        let pressY: number;
        if (fanCoversMark && !before.centre.hits) {
          // The mark is covered: that must be by a hand card, before the unpainted hit area above the cards is used.
          expect(before.centre.card, `what covers the grip mark's centre is a hand card, not ${before.centre.top}`).toBe(true);
          expect(before.free, "the grip's free hit area above the hand cards takes a press").not.toBeNull();
          pressY = before.free!;
        } else {
          expect(before.centre.hits, `a press on the grip mark's centre lands on the grip, not on ${before.centre.top}`).toBe(true);
          pressY = before.centre.y;
        }

        // The strip only lets presses through where it is empty: a hand card still takes the press on its visible top.
        const cardHit = await page.evaluate(() => Array.from(document.querySelectorAll("[data-flex-zone='playerHandRow'] [data-hand-card]")).some((card) => {
          const box = card.getBoundingClientRect();
          return document.elementsFromPoint(box.x + box.width / 2, box.y + box.height * 0.15)[0]?.closest("[data-hand-card]") != null;
        }));
        expect(cardHit, "a press on a hand card's visible top still lands on a hand card in Customize Layout").toBe(true);

        const targetX = before.x + Math.min(before.supportWidth, before.landsWidth) * 0.25;
        await page.mouse.move(before.x, pressY);
        await page.mouse.down();
        await page.mouse.move(targetX, pressY, { steps: 8 });
        // The seam sits at the pointer, give or take the lands cell's 8px left padding (flex-grow splits only the room beyond it).
        await expect.poll(async () => Math.abs((await seamReading(page)).x - targetX), { message: "the seam follows the pointer" }).toBeLessThanOrEqual(10);
        const during = await seamReading(page);
        if (framed) await frame("during");
        await page.mouse.up();
        await page.mouse.move(2, 2);
        await testInfo.attach("seam during", { body: JSON.stringify(during), contentType: "application/json" });
        // The store clamps, and snaps to an even split within 0.04 of it: the drag is far past that.
        expect(Math.abs(during.landsWidth - before.landsWidth), "the columns changed width").toBeGreaterThan(5);
      });
    }
  });
}
