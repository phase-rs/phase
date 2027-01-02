// What the blocker specs share: the adapter contract's defaults, and a state loaded through the shipped Load Game State UI
// with every card data and image request answered from the test.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import type { Page } from "@playwright/test";

function readContract(name: string): Record<string, unknown> {
  const value: unknown = JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8"));
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${name} is not an object`);
  return Object.fromEntries(Object.entries(value));
}
const envelope = readContract("state_update.json");
export const nativeDefaults = (() => {
  const data = envelope.data;
  if (!data || typeof data !== "object" || !("state" in data) || !data.state || typeof data.state !== "object") {
    throw new Error("StateUpdate contract fixture has no state");
  }
  return Object.fromEntries(Object.entries(data.state));
})();
export const nativeObjectDefaults = readContract("game_object.json");
export const nativePlayerDefaults = (() => {
  const players = nativeDefaults.players;
  const first: unknown = Array.isArray(players) ? players[0] : undefined;
  if (!first || typeof first !== "object") throw new Error("StateUpdate contract fixture has no players");
  return Object.fromEntries(Object.entries(first));
})();

export async function loadState(page: Page, database: Record<string, { name: string }>, state: unknown) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  // Every card has an image (a blank one), so the full card face is drawn as it is with art.
  const imaged = Object.fromEntries(Object.entries(database).map(([key, { name }], index) => [key, {
    oracle_id: `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`, name, mana_cost: "", cmc: 0, type_line: "", face_names: [key], colors: [], color_identity: [], keywords: [],
    faces: [{ normal: `https://cards.scryfall.io/normal/front/0/0/${index}.jpg` }],
  }]));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: imaged }));
  await page.route("https://cards.scryfall.io/**", (route) => route.fulfill({ contentType: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="488" height="680"><rect width="488" height="680" fill="#345"/></svg>' }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript(() => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", cardSize: "medium", multiplayerBoardLayout: "focused", multiplayerSplitLayoutNudgeDismissed: true,
        animationSpeedMultiplier: 0, masterVolume: 0, sfxVolume: 0, musicVolume: 0,
        battlefieldCardDisplay: "full_card", tapRotation: "mtga", logPanelLastChoice: "closed",
        cardPreviewMode: "shift", boardBackground: "none", nativeEngineEnabled: false, priorityPassingMode: "FullControl",
      },
    }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
}
