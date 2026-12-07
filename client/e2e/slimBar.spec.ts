// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// The docked desktop bar against what shares its edge: the game log, the action
// rail and a carried hand card. Loaded through the shipped Load Game State UI.
const envelope = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as {
  data: { state: { players: Record<string, unknown>[] } & Record<string, unknown> };
};
const native = envelope.data.state;
const forest = {
  name: "Forest", mana_cost: { type: "NoCost" },
  card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
};

function stateWithHand(cards: number) {
  const ids = Array.from({ length: cards }, (_, index) => index + 1);
  const objects = Object.fromEntries(ids.map((id) => [id, {
    id, card_id: id, owner: 0, controller: 0, zone: "Hand", tapped: false, face_down: false,
    flipped: false, transformed: false, damage_marked: 0, dealt_deathtouch_damage: false,
    attached_to: null, attachments: [], counters: {}, name: forest.name, power: null,
    toughness: null, loyalty: null, card_types: forest.card_type, mana_cost: forest.mana_cost,
    keywords: [], abilities: [], trigger_definitions: [], replacement_definitions: [],
    static_definitions: [], color: [], base_power: null, base_toughness: null,
    base_keywords: [], base_color: [], timestamp: id, entered_battlefield_turn: null,
  }]));
  return {
    ...native,
    objects, battlefield: [], stack: [], exile: [], command_zone: [], next_object_id: cards + 1,
    players: native.players.map((player, seat) => ({ ...player, hand: seat === 0 ? ids : [], library: [], graveyard: [] })),
    phase: "PreCombatMain", active_player: 0, priority_player: 0,
    waiting_for: { type: "Priority", data: { player: 0 } },
  };
}


async function load(page: Page, width: number, height: number, log: "open" | "closed", cards = 7) {
  await page.setViewportSize({ width, height });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: { forest } }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((logPanelLastChoice) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", animationSpeedMultiplier: 0, boardBackground: "none", nativeEngineEnabled: false,
        logPanelLastChoice, priorityPassingMode: "FullControl",
        dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true,
      },
    }));
  }, log);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(stateWithHand(cards)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.locator("[data-hand-card]")).toHaveCount(cards);
}

/** The bar's arrangement over `frames` animation frames, consecutive repeats removed. */
function barLayouts(page: Page, frames = 30) {
  return page.evaluate((frames) => new Promise<string[]>((done) => {
    const seen: string[] = [];
    let count = 0;
    const tick = () => {
      const value = document.querySelector("[data-player-bar-layout]")?.getAttribute("data-player-bar-layout") ?? "none";
      if (seen[seen.length - 1] !== value) seen.push(value);
      if (++count < frames) requestAnimationFrame(tick);
      else done(seen);
    };
    tick();
  }), frames);
}

test("the bar widens again when the game log closes, and settles", async ({ page }) => {
  await load(page, 1440, 900, "open");
  const bar = page.locator("[data-player-bar-layout]");
  await expect(bar).toHaveAttribute("data-player-bar-layout", "compact");
  expect(await barLayouts(page)).toEqual(["compact"]);
  await page.getByRole("button", { name: /close/i }).first().click();
  await expect(bar).toHaveAttribute("data-player-bar-layout", "full");
  expect(await barLayouts(page)).toEqual(["full"]);
});

/** Customize Layout, then drag the action rail's corner grip as a player would.
 *  The grip carries the rail along with it, so drag it back to its corner. */
async function enlargeRail(page: Page, pixels: number) {
  const rail = page.locator('[data-flex-zone="actionRail"]');
  const drag = async (x: number, y: number, dx: number, dy: number) => {
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + dx, y + dy, { steps: 10 });
    await page.mouse.up();
  };
  const home = (await rail.boundingBox())!;
  await page.keyboard.press("Control+Shift+L");
  const grip = (await rail.locator(".cursor-nesw-resize").boundingBox())!;
  await drag(grip.x + grip.width / 2, grip.y + grip.height / 2, -pixels, 0);
  const moved = (await rail.boundingBox())!;
  await drag(
    moved.x + moved.width / 2,
    moved.y + moved.height / 2,
    home.x + home.width - (moved.x + moved.width),
    home.y + home.height - (moved.y + moved.height),
  );
  const docked = (await rail.boundingBox())!;
  expect(Math.abs(docked.x + docked.width - (home.x + home.width))).toBeLessThan(8);
  expect(docked.width).toBeGreaterThan(home.width * 1.2);
}

/** The hand cards and the bar whose drawn box intersects the action rail's.
 *  The outer cards of a full fan are tilted, so their corners may reach a few
 *  pixels past the slot into the rail's empty edge. */
function coveredByRail(page: Page) {
  return page.evaluate(() => {
    const rail = document.querySelector('[data-flex-zone="actionRail"]')!.getBoundingClientRect();
    return Array.from(document.querySelectorAll("[data-hand-card], [data-player-bar-layout]")).flatMap((node, index) => {
      const box = node.getBoundingClientRect();
      const x = Math.min(box.right, rail.right) - Math.max(box.left, rail.left);
      const y = Math.min(box.bottom, rail.bottom) - Math.max(box.top, rail.top);
      const name = node.hasAttribute("data-hand-card") ? `card ${index}` : "bar";
      return x > 8 && y > 1 ? [`${name}: ${Math.round(x)}x${Math.round(y)}px`] : [];
    });
  });
}

test("the hand and the bar keep clear of an action rail that Flex Layout scales up", async ({ page }) => {
  await load(page, 1920, 1080, "open", 24);
  expect(await coveredByRail(page)).toEqual([]);
  await enlargeRail(page, 160);
  // Let the fan and the bar settle on the new reserve before reading them once.
  await page.waitForTimeout(600);
  expect(await coveredByRail(page)).toEqual([]);
});

// The buttons beside the bar sit outside it; the action panel must not take
// their clicks. Sizes where the bar fills its slot, with each log setting.
for (const [width, height, log] of [[1024, 768, "closed"], [1024, 768, "open"], [1366, 1024, "open"]] as const) {
  test(`the buttons beside the bar stay clickable at ${width}x${height} with the log ${log}`, async ({ page }) => {
    await load(page, width, height, log);
    const button = page.locator("[data-player-hud-side-controls] button").first();
    await expect.poll(() => button.evaluate((node) => {
      const box = node.getBoundingClientRect();
      return [0.2, 0.5, 0.8].map((at) => node.contains(document.elementFromPoint(box.left + box.width * at, box.top + box.height / 2)));
    })).toEqual([true, true, true]);
    // Nor may making room for them squeeze the bar: a tight table gives up the
    // centring first.
    expect((await page.locator("[data-player-bar-layout]").boundingBox())!.width).toBeGreaterThan(220);
  });
}

test("a card dragged from the lifted hand is drawn over the bar", async ({ page }) => {
  await load(page, 1280, 800, "closed");
  const liftTop = () => page.locator("[data-hand-lift]").evaluate((node) => node.getBoundingClientRect().top);
  const resting = await liftTop();
  await page.locator("[data-player-hand]").dispatchEvent("click");
  // The lift has finished once the cards stop moving.
  await page.waitForTimeout(600);
  const lifted = await liftTop();
  expect(resting - lifted).toBeGreaterThan(40);
  const card = (await page.locator("[data-hand-card]").nth(3).boundingBox())!;
  const bar = (await page.locator("[data-player-bar-layout]").boundingBox())!;
  const x = bar.x + bar.width / 2;
  const y = bar.y + bar.height / 2;
  await page.mouse.move(card.x + card.width / 2, card.y + 20);
  await page.mouse.down();
  await page.mouse.move(card.x + card.width / 2 + 5, card.y - 60, { steps: 6 });
  await page.mouse.move(x, y - 20, { steps: 12 });
  // One read for both: a hand that has dropped back would win the hit-test
  // whether or not a lifted one does.
  await expect.poll(() => page.evaluate(
    ([x, y, lifted]) => ({
      card: document.elementFromPoint(x, y)?.closest("[data-hand-card]") != null,
      lifted: Math.abs(document.querySelector("[data-hand-lift]")!.getBoundingClientRect().top - lifted) < 2,
    }),
    [x, y, lifted],
  )).toEqual({ card: true, lifted: true });
  await page.mouse.up();
});
