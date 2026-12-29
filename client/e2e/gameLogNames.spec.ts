/// <reference lib="dom" />
// A card name in the game log opens the card it names, wherever that card is by now.
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import type { FormatMetadata, GameAction, GameState } from "../src/adapter/types.ts";
import * as engine from "../src/wasm/engine_wasm.js";
import { visibleHandCardPoint } from "./handCardClick";

const database = Object.fromEntries(["island", "griptide", "reality shift", "grizzly bears", "serra angel"].map((key) => {
  const line = readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8")
    .split("\n").find((entry) => entry.startsWith(`{"key":${JSON.stringify(key)},`))!;
  return [key, (JSON.parse(line) as { card: unknown }).card];
}));
let checkpoint: string;
let ids: Record<string, number>;

test.beforeAll(async () => {
  await engine.default({ module_or_path: readFileSync(new URL("../src/wasm/engine_wasm_bg.wasm", import.meta.url)) });
  engine.load_card_database(new TextEncoder().encode(JSON.stringify(database)));
  const freeform = (engine.getFormatRegistry() as FormatMetadata[]).find((format) => format.format === "Freeform")!;
  const deck = { main_deck: Array<string>(60).fill("Island"), sideboard: [], commander: [] };
  engine.initialize_game({ player: deck, opponent: deck, ai_decks: [] }, 42,
    { ...freeform.default_config, allow_debug_actions: true }, { match_type: "Bo1" }, 2, 0);
  const state = () => (JSON.parse(engine.export_game_state_json()) as { state: GameState }).state;
  const submit = (actor: number, action: GameAction) => expect(engine.submit_action(actor, action), JSON.stringify(action)).toMatchObject({ status: "applied" });
  for (const seat of [0, 1]) submit(seat, { type: "MulliganDecision", data: { choice: { type: "Keep" } } });
  for (let step = 0; step < 16; step += 1) {
    const { waiting_for, phase } = state();
    if (waiting_for.type !== "Priority") throw new Error(`Unexpected opening prompt: ${waiting_for.type}`);
    if (phase === "PreCombatMain" && waiting_for.data.player === 0) break;
    submit(waiting_for.data.player, { type: "PassPriority" });
  }
  for (const [card_name, owner, zone] of [["Griptide", 0, "Hand"], ["Reality Shift", 0, "Hand"], ["Grizzly Bears", 1, "Battlefield"], ["Serra Angel", 1, "Battlefield"]] as const) {
    submit(0, { type: "Debug", data: { type: "CreateCard", data: { card_name, owner, zone, run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1 } } });
  }
  submit(0, { type: "Debug", data: { type: "AddMana", data: { player_id: 0, mana: ["Blue", "Blue", "Blue", "Blue", "Blue", "Blue"] } } });
  ids = Object.fromEntries(Object.values(state().objects).filter(({ name }) => name !== "Island").map(({ id, name }) => [name, id]));
  checkpoint = engine.export_game_state_json();
});

async function cast(page: Page, spell: string, target: string) {
  const { x, y } = await visibleHandCardPoint(page.locator(`[data-hand-card][data-object-id="${ids[spell]}"]`));
  await page.mouse.dblclick(x, y);
  await page.locator(`[data-permanent-card="${ids[target]}"]`).click();
  await expect(page.locator("[data-stack-entry]").first()).toBeVisible();
  await page.getByRole("button", { name: /^Resolve/ }).first().click();
  await expect(page.locator("[data-stack-entry]:not([data-stack-departing])")).toHaveCount(0);
}

test("a name in the game log opens its own card, also once that card lies face down", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript(() => localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: {
    language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, priorityPassingMode: "FullControl", logPanelLastChoice: "open",
    masterVolume: 0, sfxVolume: 0, musicVolume: 0, boardBackground: "none", dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
  } })));
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(checkpoint);
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.locator(`[data-permanent-card="${ids["Grizzly Bears"]}"]`)).toBeVisible();
  const names = page.locator('button[data-segment="CardName"]');
  const opens = async (name: string) => {
    // The name's own middle, as a player aims: the tap areas of names on neighbouring lines overlap.
    const text = (await names.filter({ hasText: name }).first().getByText(name, { exact: true }).boundingBox())!;
    await page.mouse.click(text.x + text.width / 2, text.y + text.height / 2);
    await expect(page.locator("[data-card-preview]").getByRole("img", { name, exact: true })).toBeVisible();
    // An empty spot of the table: a click beside the card and its preview closes a pinned one.
    // The preview starts to listen one event turn after it opens, and this click can come sooner.
    await expect(async () => {
      await page.mouse.click(200, 600);
      await expect(page.locator("[data-card-preview]")).toHaveCount(0, { timeout: 1_000 });
    }).toPass({ timeout: 15_000 });
  };

  await test.step("in the library", async () => {
    await cast(page, "Griptide", "Grizzly Bears");
    // "Grizzly Bears is targeted by Griptide" wraps, so one name is right above the other.
    const [upper, lower] = await Promise.all([names.nth(0), names.nth(1)].map((name) => name.boundingBox()));
    expect(upper!.y + upper!.height, "the two tap areas overlap").toBeGreaterThan(lower!.y);
    await expect.poll(async () => names.evaluateAll((buttons) => buttons.slice(0, 2).some((button) => {
      const row = button.closest('[role="listitem"]')?.getBoundingClientRect();
      if (!row) return false;
      const box = button.getBoundingClientRect();
      const x = box.left + box.width / 2;
      // Inspect the hit stack because a neighbouring name can overlap the same point.
      return [row.top - 1, row.bottom + 1].some((y) => (
        y > box.top && y < box.bottom && document.elementsFromPoint(x, y).includes(button)
      ));
    })), { message: "a wrapped card name is hit-testable outside its log row" }).toBe(true);
    await opens("Grizzly Bears");
    await opens("Griptide");
  });
  await test.step("face down on the battlefield", async () => {
    await cast(page, "Reality Shift", "Serra Angel");
    await expect(page.locator(`[data-permanent-card="${ids["Grizzly Bears"]}"]`)).toContainText("Manifest");
    await opens("Grizzly Bears");
  });
});
