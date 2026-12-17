/// <reference lib="dom" />
// The roll centres over the battlefield, excluding the game log and any
// side docks. Starts a real Momir AI match so the engine's
// own StartingPlayerContest event opens the overlay.

import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

import { gameObjectFactory } from "../src/test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../src/test/factories/gameStateFactory.ts";

// The serialized contract state carries the engine's private runtime defaults.
const contract = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as {
  data: { state: Record<string, unknown> };
};

const SIZES = [
  { width: 1920, height: 1080 },
  { width: 2560, height: 1440 },
  { width: 3840, height: 2160 },
];

// Momir supplies both decks, so the match only needs the five snow basics.
const snowBasics = Object.fromEntries(["Plains", "Island", "Swamp", "Mountain", "Forest"].map((subtype) => {
  const name = `Snow-Covered ${subtype}`;
  return [name.toLowerCase(), {
    name,
    mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic", "Snow"], core_types: ["Land"], subtypes: [subtype] },
    keywords: [],
    abilities: [],
    triggers: [],
    static_abilities: [],
    replacements: [],
  }];
}));

async function openContest(page: Page, log: "open" | "closed") {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: snowBasics }));
  await page.addInitScript((logPanelLastChoice) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: { language: "en", nativeEngineEnabled: false, boardBackground: "none", logPanelLastChoice },
    }));
  }, log);
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/setup?format=Momir");
  await page.getByRole("main").getByRole("button", { name: "Start Match", exact: true }).click();
  await expect(page.getByText(/won the roll/i)).toBeVisible({ timeout: 60_000 });
}

/** How far the roll's winner caption sits from the battlefield's centre. */
const offCentre = (page: Page) => page.evaluate(() => {
  const caption = Array.from(document.querySelectorAll("[role=status] *"))
    .find((element) => element.children.length === 0 && /won the roll/i.test(element.textContent ?? ""));
  const board = document.querySelector('[data-flex-zone="battlefield"]');
  if (!caption || !board) return Number.POSITIVE_INFINITY;
  const text = caption.getBoundingClientRect();
  const column = board.getBoundingClientRect();
  return Math.abs((text.left + text.width / 2) - (column.left + column.width / 2));
});

for (const { width, height } of SIZES) {
  for (const log of ["open", "closed"] as const) {
    test(`the starting-player roll centres on the board at ${width}x${height}, log ${log}`, async ({ page }, info) => {
      await page.setViewportSize({ width, height });
      await openContest(page, log);
      const logPanel = page.getByRole("region", { name: "Game log panel", exact: true });
      if (log === "open") {
        await expect(logPanel).toBeVisible();
        // The log docks beside the board: the board column ends where the log begins.
        const sides = await page.evaluate(() => ({
          boardRight: document.querySelector("[data-game-board-column]")!.getBoundingClientRect().right,
          logLeft: document.querySelector("[role=region][aria-label='Game log panel']")!.getBoundingClientRect().left,
          viewport: window.innerWidth,
        }));
        expect(Math.abs(sides.boardRight - sides.logLeft)).toBeLessThanOrEqual(1);
        expect(sides.boardRight).toBeLessThan(sides.viewport);
      } else {
        await expect(logPanel).toHaveCount(0);
      }
      await expect.poll(() => offCentre(page)).toBeLessThanOrEqual(2);
      if (log === "open") {
        // The backdrop that dims the screen and dismisses the roll covers the
        // whole viewport, the docked log included, not just the board's box.
        await expect.poll(() => dismissCoverage(page)).toEqual({
          box: { left: 0, top: 0, right: width, bottom: height },
          overLog: true,
        });
      }
      await page.screenshot({ path: info.outputPath(`dice-${width}x${height}-log-${log}.png`) });
    });
  }
}

// The roll's band is `game-board-x`, which falls back to the whole window where
// no board edges are published (a page that does not publish them). GamePage
// always publishes, so this takes the two variables away from the live page.
test("the starting-player roll's band spans the whole window when no board edges are published", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await openContest(page, "open");
  await expect(page.getByRole("region", { name: "Game log panel", exact: true })).toBeVisible();
  const band = () => page.evaluate(() => {
    const box = document.querySelector("[data-testid=dice-roll-board-box]");
    if (!box) return null;
    const sides = box.getBoundingClientRect();
    const style = getComputedStyle(box);
    return {
      left: Math.round(sides.left), right: Math.round(sides.right), viewport: window.innerWidth,
      published: style.getPropertyValue("--game-board-left") !== "" || style.getPropertyValue("--game-board-right") !== "",
    };
  });
  // Published: the band ends where the docked log begins, so taking the variables away changes it.
  await expect.poll(band).toMatchObject({ left: 0, published: true });
  expect((await band())!.right).toBeLessThan(1920 - 300);
  // Unpublished: neither variable is set anywhere above the band, which then spans the viewport.
  await page.evaluate(() => {
    const root = document.querySelector<HTMLElement>("[style*='--game-board-left']")!;
    root.style.removeProperty("--game-board-left");
    root.style.removeProperty("--game-board-right");
  });
  await expect.poll(band).toEqual({ left: 0, right: 1920, viewport: 1920, published: false });
});

/** The dismiss button's box, rounded, and whether it is what a tap in the
 *  middle of the docked log lands on. */
const dismissCoverage = (page: Page) => page.evaluate(() => {
  const button = Array.from(document.querySelectorAll("[role=status] button"))
    .find((element) => /to continue/i.test(element.getAttribute("aria-label") ?? ""));
  const log = document.querySelector("[role=region][aria-label='Game log panel']");
  if (!button || !log) return null;
  const box = button.getBoundingClientRect();
  const logBox = log.getBoundingClientRect();
  const hit = document.elementFromPoint(logBox.left + logBox.width / 2, logBox.top + logBox.height / 2);
  return {
    box: { left: Math.round(box.left), top: Math.round(box.top), right: Math.round(box.right), bottom: Math.round(box.bottom) },
    overLog: hit === button,
  };
});

// An in-game roll as wide as Matt's review describes: Contact Other Plane
// ("Roll a d20.") resolving while its caster controls four Pixie Guides and a
// level-one Barbarian Class. Each of the five says "If you would roll one or
// more dice, instead roll that many dice plus one and ignore the lowest roll.",
// so the engine rolls six d20s and shows the five it ignores beside the one
// that counts (CR 706.1, CR 706.6).
const IN_GAME_SIZES = [
  { width: 1024, height: 768 },
  { width: 1366, height: 1024 },
  { width: 1024, height: 1366 },
];

const fixtureCard = (key: string) => JSON.parse(readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8")
  .split("\n").find((line) => line.startsWith(`{"key":${JSON.stringify(key)},`))!).card as { scryfall_oracle_id: string };
// Contact Other Plane (CLB), from the engine's card-data export of the MTGJSON
// card: the integration fixture does not carry it.
const contactOtherPlane = {
  name: "Contact Other Plane",
  mana_cost: { type: "Cost", shards: ["Blue"], generic: 3 },
  card_type: { supertypes: [], core_types: ["Instant"], subtypes: [] },
  power: null, toughness: null, loyalty: null, defense: null,
  oracle_text: "Roll a d20.\n1—9 | Draw two cards.\n10—19 | Scry 2, then draw two cards.\n20 | Scry 3, then draw three cards.",
  keywords: [],
  abilities: [{
    kind: "Spell",
    effect: {
      type: "RollDie", count: { type: "Fixed", value: 1 }, sides: 20,
      results: [
        { min: 1, max: 9, effect: spell({ type: "Draw", count: { type: "Fixed", value: 2 }, target: { type: "Controller" } }) },
        { min: 10, max: 19, effect: spell(
          { type: "Scry", count: { type: "Fixed", value: 2 }, target: { type: "Controller" } },
          spell({ type: "Draw", count: { type: "Fixed", value: 2 }, target: { type: "Controller" } }),
        ) },
        { min: 20, max: 20, effect: spell(
          { type: "Scry", count: { type: "Fixed", value: 3 }, target: { type: "Controller" } },
          spell({ type: "Draw", count: { type: "Fixed", value: 3 }, target: { type: "Controller" } }),
        ) },
      ],
    },
    cost: null, sub_ability: null, duration: null, description: "Roll a d20.", target_prompt: null,
    condition: null, optional_targeting: false, optional: false, forward_result: false,
  }],
  triggers: [], static_abilities: [], replacements: [],
  scryfall_oracle_id: "a352cc67-eae8-4fa5-abba-507821c4cf47",
};
function spell(effect: object, subAbility: object | null = null) {
  return {
    kind: "Spell", effect, cost: null, sub_ability: subAbility, duration: null, description: null,
    target_prompt: null, condition: null, optional_targeting: false, optional: false, forward_result: false,
  };
}
const diceCards: Record<string, { scryfall_oracle_id: string }> = {
  "contact other plane": contactOtherPlane,
  "pixie guide": fixtureCard("pixie guide"),
  "barbarian class": fixtureCard("barbarian class"),
  island: fixtureCard("island"),
};

const printed = (name: string) => {
  const ref = { oracle_id: diceCards[name.toLowerCase()].scryfall_oracle_id, face_name: name };
  return { printed_ref: ref, base_printed_ref: ref };
};
const island = (id: number, owner: number) => gameObjectFactory.land().ownedBy(owner).controlledBy(owner)
  .named("Island").withId(id).params({
    card_id: 1, ...printed("Island"), card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Island"] },
  });
const libraries = { 0: [20, 21, 22, 23, 24, 25], 1: [40, 41, 42, 43, 44, 45] };
const contactState = {
  ...contract.data.state,
  ...gameStateFactory.withPlayers(
    { id: 0, hand: [1], library: libraries[0] },
    { id: 1, library: libraries[1] },
  ).withObjects(
    gameObjectFactory.instant().inHand().ownedBy(0).controlledBy(0).named("Contact Other Plane").withId(1)
      .withCost(["Blue"], 3).params({ card_id: 2, ...printed("Contact Other Plane") }).build(),
    ...[2, 3, 4, 5].map((id) => island(id, 0).onBattlefield().build()),
    ...[6, 7, 8, 9].map((id) => gameObjectFactory.creature(1, 3).onBattlefield().ownedBy(0).controlledBy(0)
      .named("Pixie Guide").withId(id).params({ card_id: 3, ...printed("Pixie Guide") }).build()),
    gameObjectFactory.enchantment().onBattlefield().ownedBy(0).controlledBy(0).named("Barbarian Class").withId(10)
      .params({ card_id: 4, class_level: 1, ...printed("Barbarian Class") }).build(),
    ...libraries[0].map((id) => island(id, 0).inLibrary().build()),
    ...libraries[1].map((id) => island(id, 1).inLibrary().build()),
  ).onTurn(3).build(),
  battlefield: [2, 3, 4, 5, 6, 7, 8, 9, 10],
  next_object_id: 100,
  // A fixed seed, so every run rolls the same dice: 5, 8, 5, 7, 3, 9. The
  // single highest roll is the sixth, so no tie asks which die to ignore, and
  // all six dice reach the overlay in one batch (a surviving die earlier in the
  // order would open a result branch, Scry here, before the rest were shown).
  // A 9 takes the "Draw two cards" branch, which asks nothing.
  rng_seed: 1035,
};

/** Restores the board through the shipped Load Game State path and real WASM,
 *  casts Contact Other Plane, and resolves it into the six-dice roll. With
 *  `rollAt`, the window takes that size before the roll, so the roll opens in it. */
async function rollSixDice(page: Page, log: "open" | "closed", rollAt?: { width: number; height: number }) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: diceCards }));
  await page.addInitScript((logPanelLastChoice) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", nativeEngineEnabled: false, boardBackground: "none", logPanelLastChoice,
        // Hold every priority window so the cast waits for this test.
        priorityPassingMode: "FullControl", masterMuted: true,
        // The slowest speed holds the landed roll longest while it is measured.
        animationSpeedMultiplier: 2,
      },
    }));
  }, log);
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(contactState));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByRole("button", { name: "Begin Combat", exact: true })).toBeVisible({ timeout: 60_000 });

  const card = page.locator('[data-hand-card][data-object-id="1"]');
  // A desktop double click plays a hand card. The action rail overlaps the
  // hand at some of these sizes, so the event goes to the card itself. A play
  // the board receives before it settles is dropped, so play again until the
  // spell is on the stack.
  const resolve = page.getByRole("button", { name: "Resolve", exact: true });
  await expect(async () => {
    if (!await resolve.isVisible()) await card.dispatchEvent("dblclick", undefined, { timeout: 2_000 });
    await expect(resolve).toBeVisible({ timeout: 3_000 });
  }).toPass({ timeout: 30_000 });
  await resolve.click();
  // The five replacements apply in the order the caster picks (CR 616.1); any
  // order rolls the same six dice.
  const confirmOrder = page.getByRole("button", { name: "Confirm Order", exact: true });
  await expect(confirmOrder).toBeVisible();
  if (rollAt) {
    await page.setViewportSize(rollAt);
    await expect(confirmOrder).toBeVisible();
  }
  // Each answer applies one and asks again for the rest (CR 616.1f); the
  // last one rolls the dice.
  const diceRow = page.getByTestId("dice-row");
  await expect(async () => {
    if (await confirmOrder.isVisible()) await confirmOrder.click({ timeout: 300 }).catch(() => undefined);
    await expect(diceRow).toBeVisible({ timeout: 300 });
  }).toPass({ timeout: 30_000, intervals: [0] });
}

test("six in-game dice wrap onto more rows when the board is too narrow for one", async ({ page }, info) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  // Six dice at their smallest (56 px) and five 40 px gaps take 536 px, so a
  // 500 px window (476 px between the gutters) cannot hold them in one row.
  const viewport = { width: 500, height: 900 };
  await rollSixDice(page, "closed", viewport);
  const row = page.getByTestId("dice-row");
  await expect(row.locator("xpath=./*")).toHaveCount(6);

  const layout = () => row.evaluate((element) => {
    const board = document.querySelector('[data-flex-zone="battlefield"]')!.getBoundingClientRect();
    const dice = Array.from(element.children) as HTMLElement[];
    return {
      room: element.parentElement!.clientWidth,
      dieSizes: dice.map((die) => Array.from(die.querySelectorAll<HTMLElement>("*"))
        .find((box) => box.style.width !== "")!.offsetWidth),
      // A row's dice share a bottom edge; layout offsets ignore the landing pop.
      rows: new Set(dice.map((die) => die.offsetTop + die.offsetHeight)).size,
      board: { left: board.left, right: board.right },
      pieces: [...dice, ...Array.from(element.querySelectorAll("span")).filter((span) => /^\d+$/.test(span.textContent ?? ""))]
        .map((piece) => piece.getBoundingClientRect())
        .map((box) => ({ left: box.left, right: box.right, top: box.top, bottom: box.bottom })),
    };
  });
  const badges = row.locator("span").filter({ hasText: /^\d+$/ });
  await expect(badges).toHaveCount(6);
  for (let i = 0; i < 6; i++) await expect(badges.nth(i)).toBeVisible();
  await expect.poll(async () => (await layout()).dieSizes).toEqual(Array(6).fill(56));
  const { room, rows, board, pieces } = await layout();
  expect(room).toBeLessThan(6 * 56 + 5 * 40);
  expect(rows).toBeGreaterThan(1);
  expect(pieces).toHaveLength(12);
  for (const piece of pieces) {
    expect(piece.left).toBeGreaterThanOrEqual(board.left);
    expect(piece.right).toBeLessThanOrEqual(board.right);
    expect(piece.top).toBeGreaterThanOrEqual(0);
    expect(piece.bottom).toBeLessThanOrEqual(viewport.height);
  }
  await page.screenshot({ path: info.outputPath("six-dice-wrapped-500x900.png") });
});

for (const { width, height } of IN_GAME_SIZES) {
  for (const log of ["open", "closed"] as const) {
    test(`six in-game dice fit on the board at ${width}x${height}, log ${log}`, async ({ page }, info) => {
      await page.setViewportSize({ width, height });
      await rollSixDice(page, log);
      const row = page.getByTestId("dice-row");
      await expect(row.locator("xpath=./*")).toHaveCount(6);
      // Every die has landed and shows its result badge.
      await expect(row.locator("span").filter({ hasText: /^\d+$/ })).toHaveCount(6);

      // Resolving the spell frees the stack dock. Measure the dice and the
      // field together while the overlay refits to the released space.
      const measure = () => page.evaluate(() => {
        const column = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
        const board = document.querySelector('[data-flex-zone="battlefield"]')!.getBoundingClientRect();
        const log = document.querySelector("[role=region][aria-label='Game log panel']")?.getBoundingClientRect();
        const dice = document.querySelector("[data-testid=dice-row]")!;
        const boxes = Array.from(dice.children).map((die) => die.getBoundingClientRect());
        const badges = Array.from(dice.querySelectorAll("span"))
          .filter((span) => /^\d+$/.test(span.textContent ?? ""))
          .map((span) => span.getBoundingClientRect());
        const left = Math.min(...boxes.map((box) => box.left));
        const right = Math.max(...boxes.map((box) => box.right));
        return {
          board: { left: board.left, right: board.right }, columnRight: column.right, logLeft: log?.left ?? null,
          pieces: [...boxes, ...badges].map((box) => ({ left: box.left, right: box.right, top: box.top, bottom: box.bottom })),
          offCentre: Math.abs((left + right) / 2 - (board.left + board.width / 2)),
        };
      });
      await expect(async () => {
        const layout = await measure();
        if (log === "open") {
          expect(layout.logLeft).not.toBeNull();
          expect(Math.abs(layout.columnRight - layout.logLeft!)).toBeLessThanOrEqual(1);
        } else {
          expect(layout.logLeft).toBeNull();
        }
        expect(layout.board.right).toBeLessThanOrEqual(layout.columnRight);
        expect(layout.pieces).toHaveLength(12);
        for (const piece of layout.pieces) {
          expect(piece.left).toBeGreaterThanOrEqual(layout.board.left);
          expect(piece.right).toBeLessThanOrEqual(layout.board.right);
          expect(piece.top).toBeGreaterThanOrEqual(0);
          expect(piece.bottom).toBeLessThanOrEqual(height);
        }
        expect(layout.offCentre).toBeLessThanOrEqual(2);
      }).toPass({ timeout: 2000, intervals: [50] });
      await page.screenshot({ path: info.outputPath(`six-dice-${width}x${height}-log-${log}.png`) });
    });
  }
}
