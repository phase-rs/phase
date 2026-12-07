// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";

// A large hand must stay between the pile cluster and the action rail, with the
// game log docked (its default). Loaded through the shipped Load Game State UI.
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

for (const cards of [24, 40]) {
  test(`a ${cards}-card hand stays inside its slot with the game log docked`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.route("**/card-data.json", (route) => route.fulfill({ json: { forest } }));
    await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
    await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
    await page.addInitScript(() => {
      localStorage.setItem("phase-preferences", JSON.stringify({
        version: 41,
        state: {
          language: "en", animationSpeedMultiplier: 0, cardPreviewMode: "side",
          boardBackground: "none", nativeEngineEnabled: false, logPanelLastChoice: "open",
          priorityPassingMode: "FullControl",
        },
      }));
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Load Game State", exact: true }).click();
    await page.getByRole("textbox").fill(JSON.stringify(stateWithHand(cards)));
    await page.getByRole("button", { name: "Load", exact: true }).click();
    await expect(page.locator("[data-hand-card]")).toHaveCount(cards);

    await expect(async () => {
      const read = await page.evaluate(() => {
        const row = document.querySelector<HTMLElement>('[data-flex-zone="playerHandRow"]')!;
        const box = row.getBoundingClientRect();
        const style = getComputedStyle(row);
        const faces = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-card]"));
        const rects = faces.map((face) => face.getBoundingClientRect());
        return {
          logWidth: getComputedStyle(row).getPropertyValue("--game-log-width").trim(),
          slotLeft: box.left + parseFloat(style.paddingLeft),
          slotRight: box.right - parseFloat(style.paddingRight),
          // A tilted card's corners reach a little past its layout box.
          tilt: faces[0].offsetWidth * 0.25,
          left: Math.min(...rects.map((rect) => rect.left)),
          right: Math.max(...rects.map((rect) => rect.right)),
        };
      });
      expect(read.logWidth).toBe("20rem");
      expect(read.left).toBeGreaterThanOrEqual(read.slotLeft - read.tilt);
      expect(read.right).toBeLessThanOrEqual(read.slotRight + read.tilt);
    }).toPass({ timeout: 10_000 });
  });
}
