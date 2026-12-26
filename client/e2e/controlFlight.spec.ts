// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
// A permanent that changes controller flies a copy to its new tile; while that
// copy is in the air the landing tile must still take a click at its screen
// position. The joined game's own WebSocket adapter, remote-update queue, board
// and ControlCrossLayer play the change; Playwright sends the server's frames.
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { openOnlineFixture } from "./onlineGameFixture";

const CARD = 101;
const { data: { state: nativeState } } = JSON.parse(
  readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"),
) as { data: { state: Record<string, unknown> } };
const nativeObject = JSON.parse(
  readFileSync(new URL("../../fixtures/adapter-contract/game_object.json", import.meta.url), "utf8"),
) as Record<string, unknown>;

const creature = { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] };
const manaCost = { type: "Cost", generic: 1, shards: ["Green"] };
const database = {
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: manaCost, card_type: creature, oracle_text: null,
    power: "2", toughness: "2", loyalty: null, defense: null,
    abilities: [], triggers: [], replacements: [], static_abilities: [], keywords: [],
  },
};

/** One Grizzly Bears on the battlefield, controlled by `controller`. */
function boardState(controller: number) {
  return {
    ...nativeState,
    rng_seed: 1, turn_number: 2, active_player: 0, phase: "PreCombatMain",
    seat_order: [0, 1],
    objects: {
      [CARD]: {
        ...nativeObject, id: CARD, card_id: CARD, owner: 0, controller, zone: "Battlefield",
        name: "Grizzly Bears", base_name: "Grizzly Bears",
        keywords: [], base_keywords: [],
        color: ["Green"], base_color: ["Green"],
        power: 2, toughness: 2, base_power: 2, base_toughness: 2,
        card_types: creature, base_card_types: creature, mana_cost: manaCost, base_mana_cost: manaCost,
      },
    },
    battlefield: [CARD],
    stack: [], exile: [], command_zone: [], next_object_id: 200,
    priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } },
  };
}

async function pauseClock(page: Page) {
  await page.clock.pauseAt(await page.evaluate(() => Date.now() + 1_000));
}

test("a press just after take-off keeps the landing tile under the pointer until the click", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.clock.install();
  const { deliver } = await openOnlineFixture(page, boardState(1), {
    database,
    playerCount: 2,
    yourPlayer: 0,
    preferences: {
      animationSpeedMultiplier: 2,
      pacingMultipliers: { effects: 2, combat: 1, banners: 1 },
      battlefieldCardDisplay: "full_card",
    },
  });
  const tile = page.locator(`[data-permanent-card="${CARD}"]`);
  await expect(tile).toBeVisible({ timeout: 30_000 });
  await pauseClock(page);

  await deliver(boardState(0), [
    { type: "ControllerChanged", data: { object_id: CARD, old_controller: 1, new_controller: 0 } },
  ]);

  const copy = page.locator("[data-control-cross]");
  await expect.poll(async () => {
    await page.clock.runFor(16);
    return await copy.count() === 1 && await tile.evaluate((node) => node.style.transform.includes("translate3d"));
  }, { intervals: [20], timeout: 15_000, message: "the flight and the board glide never overlapped" }).toBe(true);
  await expect(tile).toHaveAttribute("data-control-crossing", /^.*$/);

  const box = await tile.boundingBox();
  if (!box) throw new Error("the landing tile has no box on screen");
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await expect(copy).toHaveCount(0);
  await expect(tile).not.toHaveAttribute("data-control-crossing");
  await expect(tile).toHaveAttribute("data-control-still", "");
  await page.clock.runFor(16);
  await page.mouse.up();

  // The pick is the board's own selection ring on the landing tile.
  await expect(tile.locator("[data-card-affordance-highlight]")).toHaveClass(/ring-white/);
  await page.clock.resume();
});
