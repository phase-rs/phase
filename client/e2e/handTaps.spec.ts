// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
// A hand card takes the tap on every part of it that shows. The action rail is a fixed box above the hand, full width in portrait, and
// its layout wrappers paint nothing: they used to take the tap from the cards seen through them (most of the hand in portrait, a strip
// beside the rail's controls in landscape and on desktop). Painted controls over a card still take their own taps.
//
// State: the shipped Load Game State UI and the real WASM adapter; printed names, types, costs and Oracle text.
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

function readContract(name: string): Record<string, unknown> {
  const value: unknown = JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8"));
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${name} is not an object`);
  return Object.fromEntries(Object.entries(value));
}
const envelope = readContract("state_update.json");
const nativeDefaults = (envelope.data as { state: Record<string, unknown> }).state;
const nativeObjectDefaults = readContract("game_object.json");
const nativePlayerDefaults = (nativeDefaults.players as Record<string, unknown>[])[0];

const noAbilities = { abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [] };
const card = (name: string, core: string, generic: number | null, shards: string[], oracle_text: string) => ({
  name, mana_cost: generic === null ? { type: "NoCost" } : { type: "Cost", generic, shards },
  card_type: { supertypes: [], core_types: [core], subtypes: [] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text, ...noAbilities,
});
const database = {
  island: card("Island", "Land", null, [], "({T}: Add {U}.)"),
  "sol ring": card("Sol Ring", "Artifact", 1, [], "{T}: Add {C}{C}."),
};

function boardState(hand: number, seats: number) {
  const ids = Array.from({ length: seats }, (_, id) => id);
  const object = (id: number, owner: number, zone: "Hand" | "Battlefield") => {
    const source = zone === "Hand" ? database["sol ring"] : database.island;
    return {
      ...nativeObjectDefaults, id, card_id: id, owner, controller: owner, zone, name: source.name, base_name: source.name,
      card_types: source.card_type, base_card_types: source.card_type, mana_cost: source.mana_cost, base_mana_cost: source.mana_cost,
      power: null, base_power: null, toughness: null, base_toughness: null, loyalty: null, base_loyalty: null,
      color: [], base_color: [], keywords: [], base_keywords: [], abilities: [], base_abilities: [],
      trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
      replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1, entered_battlefield_turn: 0,
    };
  };
  const inHand = Array.from({ length: hand }, (_, index) => object(100 + index, 0, "Hand"));
  const lands = ids.map((seat) => object(200 + seat, seat, "Battlefield"));
  const all = [...inHand, ...lands];
  return {
    ...nativeDefaults,
    rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    players: ids.map((id) => ({ ...nativePlayerDefaults, id, library: [], graveyard: [], hand: id === 0 ? inHand.map((entry) => entry.id) : [] })),
    seat_order: ids,
    objects: Object.fromEntries(all.map((entry) => [entry.id, entry])),
    battlefield: lands.map((entry) => entry.id),
    stack: [], exile: [], command_zone: [], next_object_id: 5000,
    priority_player: 0, priority_passes: [],
    waiting_for: { type: "Priority", data: { player: 0 } },
    priority_passing_modes: { 0: "FullControl" },
  };
}

async function loadBoard(page: Page, hand: number, seats = 2) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript((layout) => {
    localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: {
      language: "en", animationSpeedMultiplier: 0, masterVolume: 0, sfxVolume: 0, musicVolume: 0,
      cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false, priorityPassingMode: "FullControl",
      multiplayerBoardLayout: layout, multiplayerSplitLayoutNudgeDismissed: true,
    } }));
  }, seats > 2 ? "split" : "focused");
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(hand, seats)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await expect(page.locator("[data-hand-card]")).toHaveCount(hand);
  await page.waitForTimeout(2000);
}

/** Every point of every hand card (4px grid): how many reach a hand card, and which elements that paint nothing take the others. */
async function sweepHand(page: Page) {
  return page.evaluate(() => {
    const only = document.createElement("style");
    only.textContent = "* { pointer-events: none !important } [data-hand-card], [data-hand-card] * { pointer-events: auto !important }";
    const cards = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-card]"));
    const points: [number, number, HTMLElement][] = [];
    document.head.append(only);
    for (const card of cards) {
      const box = card.getBoundingClientRect();
      for (let y = box.top + 2; y < Math.min(box.bottom, innerHeight); y += 4) {
        for (let x = box.left + 2; x < Math.min(box.right, innerWidth); x += 4) {
          if (x >= 0 && card.contains(document.elementFromPoint(x, y))) points.push([x, y, card]);
        }
      }
    }
    only.remove();
    const paints = (node: Element) => {
      const style = getComputedStyle(node);
      return style.backgroundColor !== "rgba(0, 0, 0, 0)" || style.backgroundImage !== "none" || parseFloat(style.borderTopWidth) > 0;
    };
    let tappable = 0;
    let highest: { x: number; y: number; id: string } | undefined;
    const unseen = new Set<string>();
    for (const [x, y, card] of points) {
      const hit = document.elementFromPoint(x, y);
      const taken = hit?.closest<HTMLElement>("[data-hand-card]");
      if (taken) {
        tappable++;
        // A finger is not a pixel: a touch screen snaps a tap near an edge to the neighbouring card.
        const solid = [[-12, 0], [12, 0], [0, 12], [0, -2]].every(([dx, dy]) => document.elementFromPoint(x + dx, y + dy)?.closest("[data-hand-card]") === taken);
        if (solid && (!highest || y < highest.y)) highest = { x, y, id: taken.dataset.objectId! };
        continue;
      }
      let node = hit;
      while (node && !node.contains(card) && !paints(node)) node = node.parentElement;
      if (!node || node.contains(card)) unseen.add(`${hit?.tagName.toLowerCase()}.${hit?.getAttribute("class")}`.slice(0, 120));
    }
    return { tappable, highest, unseen: [...unseen] };
  });
}

/** Every button in the rail that shows takes the tap at its own centre. */
async function expectRailButtonsTappable(page: Page) {
  const missed = await page.evaluate(() => Array.from(document.querySelectorAll<HTMLButtonElement>('[data-flex-zone="actionRail"] button'))
    .filter((button) => button.checkVisibility() && !button.disabled)
    .filter((button) => {
      const box = button.getBoundingClientRect();
      return !button.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
    })
    .map((button) => button.getAttribute("aria-label") ?? button.textContent));
  expect(missed).toEqual([]);
}

const sizes = [
  { name: "iPad mini portrait", width: 744, height: 1133, hand: 12, touch: true },
  { name: "iPad mini portrait", width: 744, height: 1133, hand: 7, touch: true },
  { name: "iPad portrait", width: 768, height: 1024, hand: 7, touch: true },
  { name: "iPad portrait, 4 players split", width: 768, height: 1024, hand: 7, touch: true, seats: 4 },
  { name: "iPad Air portrait", width: 820, height: 1180, hand: 7, touch: true },
  { name: "iPad Pro portrait", width: 1024, height: 1366, hand: 7, touch: true },
  { name: "iPad landscape", width: 1180, height: 820, hand: 7, touch: true },
  { name: "desktop", width: 1920, height: 1080, hand: 7, touch: false },
];

for (const size of sizes) {
  test.describe(`${size.name} ${size.width}x${size.height}`, () => {
    test.use({ viewport: { width: size.width, height: size.height }, hasTouch: size.touch, isMobile: size.touch });

    test(`every part of ${size.hand} hand cards that shows takes the tap`, async ({ page }) => {
      await loadBoard(page, size.hand, size.seats);
      const { tappable, highest, unseen } = await sweepHand(page);
      expect(unseen).toEqual([]);
      expect(tappable).toBeGreaterThan(500);
      await expectRailButtonsTappable(page);

      // A real tap on the highest tappable point of the fan (the strip the board and rail covered) reaches that card.
      await page.evaluate(() => addEventListener("pointerdown", (event) => {
        document.body.dataset.tapped = (event.target as Element).closest("[data-hand-card]")?.getAttribute("data-object-id") ?? "none";
      }, { capture: true, once: true }));
      if (size.touch) await page.touchscreen.tap(highest!.x, highest!.y);
      else await page.mouse.click(highest!.x, highest!.y);
      await expect(page.locator("body")).toHaveAttribute("data-tapped", highest!.id);
      // Below the desktop breakpoint a tap anywhere on the fan opens the full-hand drawer.
      if (size.width < 1024) await expect(page.getByText(`Hand (${size.hand})`, { exact: true })).toBeVisible();
    });
  });
}

test.describe("the rail keeps its own taps, portrait", () => {
  test.use({ viewport: { width: 744, height: 1133 }, hasTouch: true, isMobile: true });

  test("phase sheet, hand drawer and hint", async ({ page }) => {
    await loadBoard(page, 7);
    // One hint at a time: dismissing this one may bring the next, so watch this one's words.
    const hint = page.getByText("Phase skips are automatic.");
    await expect(hint).toBeVisible();
    await page.getByRole("button", { name: "Dismiss", exact: true }).tap();
    await expect(hint).toHaveCount(0);
    await page.getByRole("button", { name: /^Current phase/ }).tap();
    const row = page.getByRole("dialog").getByRole("button", { name: /^Upkeep step/ });
    await expect(row).toHaveAttribute("aria-pressed", "false");
    await row.tap();
    await expect(row).toHaveAttribute("aria-pressed", "true");
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await page.getByRole("button", { name: "View full hand (7 cards)" }).tap();
    await expect(page.getByText("Hand (7)", { exact: true })).toBeVisible();
  });
});

test.describe("the rail keeps its own taps, desktop", () => {
  test.use({ viewport: { width: 1920, height: 1080 } });

  test("layout editing still drags the rail by its empty space", async ({ page }) => {
    await loadBoard(page, 7);
    await page.mouse.click(300, 400, { button: "right" });
    await page.getByText("Customize layout…", { exact: true }).click();
    const rail = page.locator('[data-flex-zone="actionRail"]');
    const before = (await rail.boundingBox())!;
    // The rail's lower left corner is left of the narrower action panel: no control there.
    const from = { x: before.x + 12, y: before.y + before.height - 12 };
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(from.x - 200, from.y - 100, { steps: 10 });
    await page.mouse.up();
    await expect.poll(async () => Math.round(before.x - (await rail.boundingBox())!.x)).toBeGreaterThan(150);
  });
});
